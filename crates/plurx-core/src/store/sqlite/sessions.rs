use async_trait::async_trait;
use rusqlite::{params, OptionalExtension, Row};

use super::SqliteStore;
use crate::cluster::coordination::removed_job_owner_key;
use crate::domain::{
    MediaSessionActivation, MediaSessionActivationOutcome, MediaSessionActivationSettlement,
    MediaSessionEnd, MediaSessionPreparation, MediaSessionPreparationAbortRequest,
    MediaSessionPreparationCommit, MediaSessionPreparationCommitRequest,
    MediaSessionProjectionCompletion, MediaSessionRenewal, MediaSessionRequestClaim,
    MediaSessionRoute, MediaSessionStagedGeneration, MediaSessionTakeover,
    MediaSessionTakeoverCursor, MediaSessionTerminalAck, OwnedMediaSessionLease,
    MEDIA_SESSION_DRAIN_MS, MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS,
    MEDIA_SESSION_PUBLICATION_BLOCKED,
};
use crate::error::StoreError;
use crate::playback_principal::PlaybackPrincipal;
use crate::store::MediaSessionStore;

use crate::store::adaptive_resource_attempts::{
    schema as attempt_schema, transactions as attempts,
};

attempts::impl_attempt_store!(SqliteStore);

#[cfg(test)]
#[path = "../adaptive_resource_attempts/tests.rs"]
mod adaptive_attempt_tests;

#[async_trait]
impl attempts::Backend for SqliteStore {
    async fn attempt_layout(&self) -> Result<attempt_schema::Layout, StoreError> {
        self.with_conn(|conn| {
            Ok(if route_projection(conn)? == PRINCIPAL_ROUTE_COLS {
                attempt_schema::Layout::Principal
            } else {
                attempt_schema::Layout::Legacy
            })
        })
        .await
    }

    async fn attempt_read(&self, sql: String) -> Result<Vec<String>, StoreError> {
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            route_projection(&tx)?;
            let rows = tx
                .prepare(&sql)?
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            tx.commit()?;
            Ok(rows)
        })
        .await
    }

    async fn attempt_transaction(
        &self,
        statements: attempts::Statements,
    ) -> Result<(), StoreError> {
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            route_projection(&tx)?;
            for (sql, values) in statements {
                if values.is_empty() {
                    tx.execute(&sql, [])?;
                    continue;
                }
                let values = values.into_iter().map(|value| match value {
                    crate::store::sharing::Value::Integer(value) => {
                        rusqlite::types::Value::Integer(value)
                    }
                    crate::store::sharing::Value::Text(value) => {
                        rusqlite::types::Value::Text(value)
                    }
                });
                // Bound so that its text repeats: keep the compiled statement.
                tx.prepare_cached(&sql)?
                    .execute(rusqlite::params_from_iter(values))?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn attempt_activate(
        &self,
        plan: &attempts::AdoptionPlan,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        activate_with_authority(self, &plan.input.activation, None, None, None, Some(plan)).await
    }
}

const MAX_IN_FLIGHT_PER_USER: i64 = 32;
const MAX_CURRENT_PER_USER: i64 = crate::store::MEDIA_SESSION_MAX_CURRENT_PER_USER;
const MAX_REQUEST_ROWS_PER_USER: i64 = 4_096;
const MAX_SESSION_ROWS_PER_USER: i64 = crate::store::MEDIA_SESSION_MAX_SESSION_ROWS_PER_USER;
const MAX_RENEWALS: usize = 256;
const MAX_TAKEOVER_CANDIDATES: usize = 64;
const MAX_OWNED: i64 = crate::store::MEDIA_SESSION_MAX_OWNED;
const MAINTENANCE_BATCH: i64 = 256;
const MAX_MEDIA_MILLIS: i64 = crate::store::MEDIA_SESSION_MAX_MEDIA_MILLIS;
const MAX_TERMINAL_ACK_BYTES: usize = 64 * 1024;
const TAKEOVER_RECOVERY_MS: i64 = 60 * 1_000;
const FAILED_RETENTION_MS: i64 = 60 * 60 * 1_000;
const RESOLVED_RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
const LEGACY_ROUTE_COLS: &str = "incarnation_id, session_id, user_id, playback_id, \
    request_fingerprint, owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason, \
    publication_ready_at_ms, recipe_json, response_json, produced_playable_through_ms, fetched_through_ms, \
    media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms, recovery_epoch, \
    drain_deadline_ms, ('local:' || user_id) AS owner_key, \
    'local' AS principal_kind, NULL AS share_grant_id, NULL AS share_viewer_key";

const PRINCIPAL_ROUTE_COLS: &str = "incarnation_id, session_id, user_id, playback_id, \
    request_fingerprint, owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason, \
    publication_ready_at_ms, recipe_json, response_json, produced_playable_through_ms, fetched_through_ms, \
    media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms, recovery_epoch, \
    drain_deadline_ms, owner_key, principal_kind, share_grant_id, share_viewer_key";

fn route_projection(conn: &rusqlite::Connection) -> rusqlite::Result<&'static str> {
    let columns: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM pragma_table_info('media_sessions')
         WHERE name IN ('owner_key','principal_kind','share_grant_id','share_viewer_key')",
        )?
        .query_row([], |row| row.get(0))?;
    match columns {
        0 => Ok(LEGACY_ROUTE_COLS),
        4 => Ok(PRINCIPAL_ROUTE_COLS),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn local_owner_predicate(rebuilt: bool, parameter: usize) -> String {
    if rebuilt {
        format!("owner_key = ('local:' || ?{parameter})")
    } else {
        format!("user_id = ?{parameter}")
    }
}

// Incarnation-only worker methods cannot manufacture Shared admission. Until
// their grant/scope/floor proof exists, a rebuilt-schema authority extension
// requires the stored Local principal and its current user in the same write.
fn live_local_session_predicate(rebuilt: bool, table: &str) -> String {
    let principal = if rebuilt {
        format!("{table}.principal_kind = 'local' AND EXISTS (SELECT 1 FROM users local_owner WHERE local_owner.id = {table}.user_id)")
    } else {
        "1 = 1".into()
    };
    // Remote Source and Plex source owners require their dedicated proofs.
    // Preserve legacy Local recipe tolerance without evaluating malformed JSON.
    format!("({principal}) AND COALESCE(json_extract(CASE WHEN json_valid({table}.recipe_json) THEN {table}.recipe_json ELSE '{{}}' END,'$.kind'),'') NOT IN ('remote_source','plex_source')")
}

fn quality_cancellation_from_row(
    row: &Row<'_>,
) -> rusqlite::Result<crate::store::QualityCancellationReceipt> {
    Ok(crate::store::QualityCancellationReceipt {
        receipt_key: row.get(0)?,
        generation: row.get(1)?,
        session_id: row.get(2)?,
        owner_node_id: row.get(3)?,
        owner_epoch: row.get(4)?,
        client_instance_id: row.get(5)?,
        lifetime_id: row.get(6)?,
        recipe_revision: row.get(7)?,
        accepted_sequence: row.get(8)?,
        state: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
    })
}

fn route_from_row(row: &Row<'_>) -> rusqlite::Result<MediaSessionRoute> {
    let kind: String = row.get(22)?;
    let grant: Option<String> = row.get(23)?;
    let viewer: Option<String> = row.get(24)?;
    let owner_key: String = row.get(21)?;
    let principal = crate::playback_principal::PlaybackPrincipal::from_projection(
        &kind,
        row.get(2)?,
        grant.as_deref(),
        viewer.as_deref(),
        &owner_key,
    )
    .map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(21, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(MediaSessionRoute {
        incarnation_id: row.get(0)?,
        session_id: row.get(1)?,
        principal,
        playback_id: row.get(3)?,
        request_fingerprint: row.get(4)?,
        owner_node_id: row.get(5)?,
        owner_epoch: row.get(6)?,
        lease_expires_at_ms: row.get(7)?,
        state: row.get(8)?,
        terminal_reason: row.get(9)?,
        publication_ready_at_ms: row.get(10)?,
        recipe_json: row.get(11)?,
        response_json: row.get(12)?,
        produced_playable_through_ms: row.get(13)?,
        fetched_through_ms: row.get(14)?,
        media_origin_ms: row.get(15)?,
        media_sequence: row.get(16)?,
        discontinuity_sequence: row.get(17)?,
        updated_at_ms: row.get(18)?,
        recovery_epoch: row.get(19)?,
        drain_deadline_ms: row.get(20)?,
    })
}

fn terminal_ack_from_row(row: &Row<'_>) -> rusqlite::Result<MediaSessionTerminalAck> {
    Ok(MediaSessionTerminalAck {
        incarnation_id: row.get(0)?,
        session_id: row.get(1)?,
        owner_node_id: row.get(2)?,
        owner_epoch: row.get(3)?,
        client_instance_id: row.get(4)?,
        sequence: row.get(5)?,
        request_fingerprint: row.get(6)?,
        response_json: row.get(7)?,
        expires_at_ms: row.get(8)?,
        updated_at_ms: row.get(9)?,
    })
}

fn valid_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}

fn valid_terminal_ack(ack: &MediaSessionTerminalAck) -> bool {
    valid_uuid(&ack.incarnation_id)
        && valid_uuid(&ack.session_id)
        && !ack.owner_node_id.is_empty()
        && ack.owner_node_id.len() <= 256
        && ack.owner_epoch > 0
        && valid_uuid(&ack.client_instance_id)
        && ack.sequence > 0
        && valid_fingerprint(&ack.request_fingerprint)
        && !ack.response_json.is_empty()
        && ack.response_json.len() <= MAX_TERMINAL_ACK_BYTES
        && ack.updated_at_ms > 0
        && ack.expires_at_ms > ack.updated_at_ms
}

fn valid_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_claim(
    user_id: i64,
    request_id: &str,
    fingerprint: &str,
    playback_id: &str,
    incarnation_id: &str,
    now_ms: i64,
    expires_at_ms: i64,
) -> Result<(), StoreError> {
    if user_id <= 0
        || request_id.is_empty()
        || request_id.len() > 128
        || !valid_fingerprint(fingerprint)
        || playback_id.is_empty()
        || playback_id.len() > 128
        || playback_id
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        || !valid_uuid(incarnation_id)
        || expires_at_ms <= now_ms
    {
        return Err(StoreError::Task(
            "invalid media-session request claim".to_owned(),
        ));
    }
    Ok(())
}

fn validate_activation(activation: &MediaSessionActivation) -> Result<(), StoreError> {
    if serde_json::from_str::<serde_json::Value>(&activation.recipe_json)
        .ok()
        .is_some_and(|recipe| {
            matches!(
                recipe.get("kind").and_then(serde_json::Value::as_str),
                Some("remote_source" | "plex_source")
            )
        })
    {
        return Err(crate::sharing::invalid());
    }
    if !activation
        .principal
        .local_user_id()
        .is_some_and(|id| id > 0)
    {
        return Err(StoreError::Task(
            "invalid media-session activation".to_owned(),
        ));
    }
    validate_activation_shape(activation)
}

fn validate_activation_shape(activation: &MediaSessionActivation) -> Result<(), StoreError> {
    let valid = valid_uuid(&activation.incarnation_id)
        && valid_uuid(&activation.session_id)
        && activation.principal.valid_admission_shape()
        && !activation.playback_id.is_empty()
        && activation.playback_id.len() <= 128
        && activation
            .expected_predecessor_incarnation_id
            .as_ref()
            .is_none_or(|value| valid_uuid(value))
        && (activation.fence_predecessor
            || activation.expected_predecessor_incarnation_id.is_none())
        && activation
            .request_id
            .as_ref()
            .is_none_or(|value| !value.is_empty() && value.len() <= 128)
        && valid_fingerprint(&activation.request_fingerprint)
        && !activation.owner_node_id.is_empty()
        && activation.owner_node_id.len() <= 256
        && activation.recipe_json.len() <= 32 * 1024
        && activation.response_json.len() <= 64 * 1024
        && activation.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
        && (-MAX_MEDIA_MILLIS..=MAX_MEDIA_MILLIS).contains(&activation.media_origin_ms)
        && activation.lease_expires_at_ms > activation.now_ms
        // Zero is the sentinel the statement reads as "no expectation", so an
        // activation may not state it: a caller that meant "no ask" says
        // `None`, and one that says `Some(0)` is asking for a revision the
        // table's own CHECK forbids. Refused here rather than silently
        // admitting everything.
        && activation
            .expected_desired_revision
            .is_none_or(|revision| revision > 0);
    if valid {
        Ok(())
    } else {
        Err(StoreError::Task(
            "invalid media-session activation".to_owned(),
        ))
    }
}

/// The selection upsert of [`record_desired_selection`], run inside the
/// claim's transaction (D3c) under the same predicate the replicated store
/// states: it writes only while this attempt's claim row is there, `starting`
/// and unexpired, and never over an ask stamped with a later arrival
/// (`arrived_at_ms`, D3 review S2). The incarnation is a fresh UUID, so no earlier attempt
/// matches. SQLite rolls back with the transaction, but the predicate is kept
/// so both stores answer the same cases the same way, not by relying on the
/// rollback.
#[allow(clippy::too_many_arguments)]
fn record_claimed_selection(
    tx: &rusqlite::Transaction<'_>,
    rebuilt: bool,
    user_id: i64,
    playback_id: &str,
    digest: &str,
    canonical_form: &str,
    request_id: &str,
    incarnation_id: &str,
    now_ms: i64,
    arrived_at_ms: i64,
) -> Result<crate::domain::DesiredOwnership, StoreError> {
    let owner_1 = local_owner_predicate(rebuilt, 1);
    let (columns, values, conflict) = if rebuilt {
        ("owner_key, principal_kind, user_id, share_grant_id, share_viewer_key, playback_id, revision, digest, canonical_form, updated_at_ms",
         "('local:' || ?1), 'local', ?1, NULL, NULL, ?2, 1, ?3, ?4, ?8", "owner_key, playback_id")
    } else {
        (
            "user_id, playback_id, revision, digest, canonical_form, updated_at_ms",
            "?1, ?2, 1, ?3, ?4, ?8",
            "user_id, playback_id",
        )
    };
    let changed = tx.execute(
        &format!(
            "INSERT INTO media_playback_desired
             ({columns})
         SELECT {values}
          WHERE EXISTS (SELECT 1 FROM media_session_requests
                         WHERE {owner_1} AND request_id = ?6 AND incarnation_id = ?7
                           AND state = 'starting' AND claim_expires_at_ms > ?5)
         ON CONFLICT({conflict}) DO UPDATE SET
             revision = CASE
                 WHEN media_playback_desired.digest = excluded.digest
                     THEN media_playback_desired.revision
                 ELSE media_playback_desired.revision + 1
             END,
             digest = excluded.digest,
             canonical_form = excluded.canonical_form,
             updated_at_ms = CASE
                 WHEN media_playback_desired.digest = excluded.digest
                     THEN media_playback_desired.updated_at_ms
                 ELSE excluded.updated_at_ms
             END
          WHERE media_playback_desired.updated_at_ms <= excluded.updated_at_ms"
        ),
        rusqlite::params![
            user_id,
            playback_id,
            digest,
            canonical_form,
            now_ms,
            request_id,
            incarnation_id,
            arrived_at_ms
        ],
    )?;
    // No row changed: an older arrival that did not replace a newer ask. The
    // row that stands is the answer; with none, the principal is unavailable.
    let standing = desired_within(tx, user_id, playback_id)?;
    if changed != 1 && standing.is_none() {
        return Err(StoreError::Task(
            "desired-selection principal is unavailable".into(),
        ));
    }
    standing.ok_or_else(|| StoreError::Database("desired selection vanished".into()))
}

/// The bounds the table's own CHECK constraints enforce, refused before the
/// statement rather than as a database error.
///
/// Same reason every other validator here exists: a constraint violation
/// arrives as an opaque database failure that a caller cannot act on and an
/// operator cannot read, and the two backends have to refuse the same inputs
/// or a replicated import disagrees with the node it imported from.
fn validate_desired_selection(
    playback_id: &str,
    digest: &str,
    canonical_form: &str,
    now_ms: i64,
) -> Result<(), StoreError> {
    let valid = (1..=128).contains(&playback_id.len())
        && digest.len() == 64
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
        && (1..=512).contains(&canonical_form.len())
        && now_ms > 0;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Task("invalid desired selection".to_owned()))
    }
}

fn desired_within(
    conn: &rusqlite::Connection,
    user_id: i64,
    playback_id: &str,
) -> Result<Option<crate::domain::DesiredOwnership>, StoreError> {
    let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
    let owner = local_owner_predicate(rebuilt, 1);
    let projection = if rebuilt {
        "owner_key, principal_kind, user_id, share_grant_id, share_viewer_key"
    } else {
        "('local:' || user_id), 'local', user_id, NULL, NULL"
    };
    let mut statement = conn.prepare(&format!(
        "SELECT revision, digest, canonical_form, updated_at_ms, {projection}
           FROM media_playback_desired
          WHERE {owner} AND playback_id = ?2"
    ))?;
    let mut rows = statement.query(rusqlite::params![user_id, playback_id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let owner_key: String = row.get(4)?;
    let kind: String = row.get(5)?;
    let grant: Option<String> = row.get(7)?;
    let viewer: Option<String> = row.get(8)?;
    let principal = crate::playback_principal::PlaybackPrincipal::from_projection(
        &kind,
        row.get(6)?,
        grant.as_deref(),
        viewer.as_deref(),
        &owner_key,
    )
    .map_err(|_| StoreError::Task("invalid desired principal projection".into()))?;
    Ok(Some(crate::domain::DesiredOwnership {
        principal,
        playback_id: playback_id.to_owned(),
        revision: row.get(0)?,
        digest: row.get(1)?,
        canonical_form: row.get(2)?,
        updated_at_ms: row.get(3)?,
    }))
}

fn validate_preparation(preparation: &MediaSessionPreparation) -> Result<(), StoreError> {
    let valid = preparation.quality_cancellation_key.as_ref().is_none_or(|key| valid_fingerprint(key))
        && valid_uuid(&preparation.incarnation_id)
        && valid_uuid(&preparation.session_id)
        && valid_uuid(&preparation.expected_predecessor_incarnation_id)
        // A successor staged against itself is not a successor. The pointer
        // CAS below would pass for it, because the pointer would name it.
        && preparation.expected_predecessor_incarnation_id != preparation.incarnation_id
        && !preparation.expected_predecessor_owner_node_id.is_empty()
        && preparation.expected_predecessor_owner_node_id.len() <= 256
        && preparation.expected_predecessor_owner_epoch > 0
        && preparation.principal.local_user_id().is_some_and(|id| id > 0)
        && !preparation.playback_id.is_empty()
        && preparation.playback_id.len() <= 128
        && valid_fingerprint(&preparation.request_fingerprint)
        && !preparation.owner_node_id.is_empty()
        && preparation.owner_node_id.len() <= 256
        && preparation.recipe_json.len() <= 32 * 1024
        && preparation.response_json.len() <= 64 * 1024
        && (-MAX_MEDIA_MILLIS..=MAX_MEDIA_MILLIS).contains(&preparation.media_origin_ms)
        && preparation.now_ms > 0
        && preparation.deadline_ms > preparation.now_ms;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Task(
            "invalid media-session preparation".to_owned(),
        ))
    }
}

/// End one staged successor, every write gated on its ledger row.
///
/// The gating is the safety property and it has to be in the SQL, not in a
/// predicate applied to the result: the incarnation id alone names any session
/// in the database, so an `UPDATE … WHERE incarnation_id = ?` would end a
/// stranger's live stream and then report that it had lost. `playback_id` is
/// caller-supplied and `user_id` is not otherwise consulted, so there is no
/// boundary here except this one.
///
/// The ledger row is deleted LAST, because the three writes before it read it.
///
/// Deliberately says nothing about whether it did anything. The caller derives
/// that from a re-read plus a predicate, never from `rows_affected`, so an
/// owner retrying an abort after a crash reads the same answer as the first
/// attempt rather than a spurious loss.
fn abort_staged_generation(
    tx: &rusqlite::Transaction<'_>,
    user_id: i64,
    playback_id: &str,
    staged_incarnation_id: &str,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    let rebuilt = route_projection(tx)? == PRINCIPAL_ROUTE_COLS;
    let owner_1 = local_owner_predicate(rebuilt, 1);
    let owner_3 = local_owner_predicate(rebuilt, 3);
    let owner_4 = local_owner_predicate(rebuilt, 4);
    let retired = tx.execute(
        &format!(
            "UPDATE media_sessions
            SET state = 'ended', terminal_reason = 'replaced',
                lease_expires_at_ms = ?1, updated_at_ms = ?1
          WHERE incarnation_id = ?2 AND state != 'ended' AND {owner_3}
            AND EXISTS (SELECT 1 FROM media_session_preparations
              WHERE {owner_3} AND playback_id = ?4
                AND staged_incarnation_id = ?2)"
        ),
        params![now_ms, staged_incarnation_id, user_id, playback_id],
    )?;
    // The next two carry BOTH guards. "Ended at this instant" alone is not
    // proof the retirement above fired: `now_ms` is the caller's, not the
    // retirement's, so a row that happened to be ended at exactly that
    // millisecond by anything else would satisfy it — and an incarnation id
    // names any session in the database. The ledger EXISTS is what makes this
    // a staged successor of this playback; the timestamp is what makes it
    // this abort's own work.
    tx.execute(
        &format!(
            "DELETE FROM cache_consumer_pins
          WHERE consumer_kind = 'media_session' AND consumer_id = ?1
            AND EXISTS (SELECT 1 FROM media_sessions
              WHERE incarnation_id = ?1 AND state = 'ended' AND updated_at_ms = ?2 AND {owner_3})
            AND EXISTS (SELECT 1 FROM media_session_preparations
              WHERE {owner_3} AND playback_id = ?4 AND staged_incarnation_id = ?1)"
        ),
        params![staged_incarnation_id, now_ms, user_id, playback_id],
    )?;
    tx.execute(
        &format!(
            "UPDATE job_leases
            SET expires_at_ms = CASE
                  WHEN expires_at_ms < ?1 THEN expires_at_ms ELSE ?1 END,
                revision = revision + 1, updated_at_ms = ?1
          WHERE resource = ?2 AND revision < 9223372036854775807
            AND EXISTS (SELECT 1 FROM media_sessions
              WHERE incarnation_id = ?3 AND state = 'ended' AND updated_at_ms = ?1 AND {owner_4})
            AND EXISTS (SELECT 1 FROM media_session_preparations
              WHERE {owner_4} AND playback_id = ?5 AND staged_incarnation_id = ?3)"
        ),
        params![
            now_ms,
            format!("session:{staged_incarnation_id}"),
            staged_incarnation_id,
            user_id,
            playback_id,
        ],
    )?;
    tx.execute(
        &format!(
            "DELETE FROM media_session_preparations
          WHERE {owner_1} AND playback_id = ?2 AND staged_incarnation_id = ?3"
        ),
        params![user_id, playback_id, staged_incarnation_id],
    )?;
    Ok(retired)
}

/// Stage one preparation inside the caller's transaction.
///
/// The caller owns commit versus rollback. Returning `None` therefore leaves
/// no partial lease/session/ledger writes behind, which lets the ordinary
/// prepare and the occupied-slot rejoin share exactly the same admission and
/// replay rules.
fn prepare_within(
    tx: &rusqlite::Transaction<'_>,
    preparation: &MediaSessionPreparation,
) -> Result<Option<MediaSessionRoute>, StoreError> {
    let rebuilt = route_projection(tx)? == PRINCIPAL_ROUTE_COLS;
    let user_id = crate::store::local_media_principal_id(&preparation.principal)?;
    if rebuilt
        && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
            [user_id],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    let owner_1 = local_owner_predicate(rebuilt, 1);
    let owner_column = if rebuilt { "owner_key" } else { "user_id" };
    let owner_value_1 = if rebuilt { "('local:' || ?1)" } else { "?1" };
    let extra_columns = if rebuilt {
        ", owner_key, principal_kind, share_grant_id, share_viewer_key"
    } else {
        ""
    };
    let extra_values_1 = if rebuilt {
        ", ('local:' || ?1), 'local', NULL, NULL"
    } else {
        ""
    };
    let extra_values_3 = if rebuilt {
        ", ('local:' || ?3), 'local', NULL, NULL"
    } else {
        ""
    };
    let prior_key: Option<String> = tx.query_row("SELECT cancellation_key FROM quality_preparation_owners WHERE staged_incarnation_id = ?1",
        [&preparation.incarnation_id], |row| row.get(0)).optional()?;
    if prior_key.as_deref()
        != Some(
            preparation
                .quality_cancellation_key
                .as_deref()
                .unwrap_or(""),
        )
        && prior_key.is_some()
    {
        return Ok(None);
    }
    if let Some(key) = preparation.quality_cancellation_key.as_ref() {
        let other: Option<String> = tx.query_row("SELECT staged_incarnation_id FROM quality_preparation_owners WHERE cancellation_key = ?1", [key], |row| row.get(0)).optional()?;
        if other
            .as_ref()
            .is_some_and(|id| id != &preparation.incarnation_id)
        {
            return Ok(None);
        }
        let cancelled: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = ?1)",
            [key],
            |row| row.get(0),
        )?;
        if cancelled {
            return Ok(None);
        }
    }
    let predecessor_is_authoritative = tx
        .query_row(
            &format!(
                "SELECT 1 FROM media_playback_pointers pointer
              JOIN media_sessions predecessor
                ON predecessor.incarnation_id = pointer.current_incarnation_id
               AND predecessor.{owner_column} = pointer.{owner_column}
             WHERE pointer.{owner_column} = {owner_value_1} AND pointer.playback_id = ?2
               AND pointer.current_incarnation_id = ?3
               AND predecessor.owner_node_id = ?4
               AND predecessor.owner_epoch = ?5
               AND predecessor.state = 'active'"
            ),
            params![
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id,
                preparation.expected_predecessor_incarnation_id,
                preparation.expected_predecessor_owner_node_id,
                preparation.expected_predecessor_owner_epoch,
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !predecessor_is_authoritative {
        return Ok(None);
    }
    // The ask has to still be the one this successor is for.
    //
    // Inside the transaction rather than before it, which is the whole point:
    // the source file read and the height resolution that precede staging are
    // awaits, and an ask that lands across them is exactly what a pre-await
    // check cannot see. Single-writer SQLite makes the window smaller than the
    // replicated backend's, not absent — the caller still awaits between
    // reading the ask and calling this.
    //
    // A missing row admits. A playback that predates this schema, or one whose
    // viewer has never sent an intent-changing request, has no ask to disagree
    // with, and fencing every session older than the node's own schema would
    // be a worse failure than the one this closes.
    if let Some(expected) = preparation.expected_desired_revision {
        let ask_still_current = tx
            .query_row(
                &format!(
                    "SELECT 1 FROM media_playback_desired
                  WHERE {owner_1} AND playback_id = ?2 AND revision != ?3"
                ),
                params![
                    crate::store::local_media_principal_id(&preparation.principal)?,
                    preparation.playback_id,
                    expected
                ],
                |_| Ok(()),
            )
            .optional()?
            .is_none();
        if !ask_still_current {
            return Ok(None);
        }
    }
    let existing = tx
        .query_row(
            &format!(
                "SELECT {} FROM media_session_preparations
                  WHERE {owner_1} AND playback_id = ?2",
                staged_projection(tx)?
            ),
            params![
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id
            ],
            staged_from_row,
        )
        .optional()?;
    if let Some(existing) = existing {
        if preparation.quality_cancellation_key.is_some() && prior_key.is_none() {
            return Ok(None);
        }
        let replay = existing.staged_incarnation_id == preparation.incarnation_id
            && existing.expected_predecessor_incarnation_id
                == preparation.expected_predecessor_incarnation_id;
        return if replay {
            Ok(tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(tx)?
                    ),
                    [preparation.incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| preparation_route_matches(route, preparation)))
        } else {
            Ok(None)
        };
    }

    let current_pointer = tx
        .query_row(
            &format!(
                "SELECT current_incarnation_id FROM media_playback_pointers
              WHERE {owner_1} AND playback_id = ?2"
            ),
            params![
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id
            ],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if current_pointer.as_deref() != Some(preparation.expected_predecessor_incarnation_id.as_str())
    {
        return Ok(None);
    }

    // A preparation reaps nothing, so the pointed-at predecessor remains in
    // every admission count. During a rejoin the caller has already ended the
    // old staged row in this transaction, which naturally frees its live slot
    // before these reads run.
    let current: i64 = tx.query_row(
        &format!(
            "SELECT COUNT(*) FROM media_sessions
          WHERE {owner_1} AND state IN ('starting', 'active')
            AND lease_expires_at_ms > ?2 AND incarnation_id != ?3"
        ),
        params![
            crate::store::local_media_principal_id(&preparation.principal)?,
            preparation.now_ms,
            preparation.incarnation_id,
        ],
        |row| row.get(0),
    )?;
    let session_rows: i64 = tx.query_row(
        &format!(
            "SELECT COUNT(*) FROM media_sessions
          WHERE {owner_1} AND incarnation_id != ?2"
        ),
        params![
            crate::store::local_media_principal_id(&preparation.principal)?,
            preparation.incarnation_id
        ],
        |row| row.get(0),
    )?;
    let owner_current: i64 = tx.query_row(
        "SELECT COUNT(*) FROM media_sessions
          WHERE owner_node_id = ?1 AND state = 'active'
            AND lease_expires_at_ms > ?2 AND incarnation_id != ?3",
        params![
            preparation.owner_node_id,
            preparation.now_ms,
            preparation.incarnation_id,
        ],
        |row| row.get(0),
    )?;
    if current >= MAX_CURRENT_PER_USER
        || session_rows >= MAX_SESSION_ROWS_PER_USER
        || owner_current >= MAX_OWNED
    {
        return Ok(None);
    }

    let removed_owner: i64 = tx.query_row(
        "SELECT COUNT(*) FROM settings WHERE key = ?1",
        params![removed_job_owner_key(&preparation.owner_node_id)],
        |row| row.get(0),
    )?;
    if removed_owner > 0 {
        return Ok(None);
    }
    let staged_elsewhere: i64 = tx.query_row(
        "SELECT COUNT(*) FROM media_session_preparations
          WHERE staged_incarnation_id = ?1",
        params![preparation.incarnation_id],
        |row| row.get(0),
    )?;
    if staged_elsewhere > 0 {
        return Ok(None);
    }

    if tx.execute(
        "INSERT INTO job_leases
            (resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms)
         VALUES (?1, ?2, 1, 1, ?3, ?4)
         ON CONFLICT(resource) DO UPDATE SET
            expires_at_ms = excluded.expires_at_ms,
            revision = job_leases.revision + 1,
            updated_at_ms = excluded.updated_at_ms
         WHERE job_leases.owner_node_id = excluded.owner_node_id
           AND job_leases.fence = 1 AND job_leases.expires_at_ms > ?4
           AND job_leases.revision < 9223372036854775807",
        params![
            format!("session:{}", preparation.incarnation_id),
            preparation.owner_node_id,
            preparation.deadline_ms,
            preparation.now_ms,
        ],
    )? != 1
    {
        return Ok(None);
    }
    tx.execute(
        &format!(
            "INSERT INTO media_sessions
            (incarnation_id, session_id, user_id, playback_id, request_fingerprint,
             owner_node_id, owner_epoch, lease_expires_at_ms, state, recipe_json,
             response_json, produced_playable_through_ms, fetched_through_ms,
             media_origin_ms, media_sequence, discontinuity_sequence,
             publication_ready_at_ms, updated_at_ms, recovery_epoch{extra_columns})
         -- The staged successor inherits its predecessor's epoch, read from
         -- the predecessor's own row rather than passed in. A successor
         -- continues one playback, so minting here would grant a second
         -- automatic recovery to a playback that has already spent its one.
         -- Reading it here means no caller can get it wrong.
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, 'active', ?8, ?9,
                0, 0, ?10, 0, 0, ?11, ?12,
                COALESCE((SELECT recovery_epoch FROM media_sessions
                           WHERE incarnation_id = ?13), ''){extra_values_3}"
        ),
        params![
            preparation.incarnation_id,
            preparation.session_id,
            crate::store::local_media_principal_id(&preparation.principal)?,
            preparation.playback_id,
            preparation.request_fingerprint,
            preparation.owner_node_id,
            preparation.deadline_ms,
            preparation.recipe_json,
            preparation.response_json,
            preparation.media_origin_ms,
            MEDIA_SESSION_PUBLICATION_BLOCKED,
            preparation.now_ms,
            preparation.expected_predecessor_incarnation_id,
        ],
    )?;
    tx.execute(
        &format!(
            "INSERT INTO media_session_preparations
            (user_id, playback_id, staged_incarnation_id,
             expected_predecessor_incarnation_id, deadline_ms,
             created_at_ms, updated_at_ms{extra_columns})
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6{extra_values_1})"
        ),
        params![
            crate::store::local_media_principal_id(&preparation.principal)?,
            preparation.playback_id,
            preparation.incarnation_id,
            preparation.expected_predecessor_incarnation_id,
            preparation.deadline_ms,
            preparation.now_ms,
        ],
    )?;
    tx.execute("INSERT INTO quality_preparation_owners(staged_incarnation_id, cancellation_key) VALUES (?1, ?2)",
        params![preparation.incarnation_id, preparation.quality_cancellation_key.as_deref().unwrap_or("")])?;
    Ok(tx
        .query_row(
            &format!(
                "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                route_cols = route_projection(tx)?
            ),
            [preparation.incarnation_id.as_str()],
            route_from_row,
        )
        .optional()?
        .filter(|route| preparation_route_matches(route, preparation)))
}

/// Exact immutable identity for a preparation replay.
///
/// Kept identical to the replicated twin's, because a replay that reads back
/// on one backend and loses on the other is the §2.4 failure mode with a
/// different name. Progress and lease coordinates are deliberately absent:
/// they are monotone durable state a replay must read back, never restore.
fn preparation_route_matches(
    route: &MediaSessionRoute,
    preparation: &MediaSessionPreparation,
) -> bool {
    route.incarnation_id == preparation.incarnation_id
        && route.session_id == preparation.session_id
        && route.principal == preparation.principal
        && route.playback_id == preparation.playback_id
        && route.request_fingerprint == preparation.request_fingerprint
        && route.owner_node_id == preparation.owner_node_id
        && route.owner_epoch == 1
        && crate::store::PreparedOutputSeal::reserved_json_matches(preparation, route)
        && route.media_origin_ms == preparation.media_origin_ms
        && route.state == "active"
        && route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
}

fn staged_from_row(row: &Row<'_>) -> rusqlite::Result<MediaSessionStagedGeneration> {
    Ok(MediaSessionStagedGeneration {
        principal: projected_principal(row, 0, 7)?,
        playback_id: row.get(1)?,
        staged_incarnation_id: row.get(2)?,
        expected_predecessor_incarnation_id: row.get(3)?,
        deadline_ms: row.get(4)?,
        created_at_ms: row.get(5)?,
        updated_at_ms: row.get(6)?,
    })
}

const LEGACY_STAGED_COLS: &str = "user_id, playback_id, staged_incarnation_id, \
    expected_predecessor_incarnation_id, deadline_ms, created_at_ms, updated_at_ms, \
    ('local:' || user_id), 'local', NULL, NULL";
const PRINCIPAL_STAGED_COLS: &str = "user_id, playback_id, staged_incarnation_id, \
    expected_predecessor_incarnation_id, deadline_ms, created_at_ms, updated_at_ms, \
    owner_key, principal_kind, share_grant_id, share_viewer_key";

fn staged_projection(conn: &rusqlite::Connection) -> rusqlite::Result<&'static str> {
    let columns: i64 = conn
        .prepare_cached(
            "SELECT count(*) FROM pragma_table_info('media_session_preparations')
         WHERE name IN ('owner_key','principal_kind','share_grant_id','share_viewer_key')",
        )?
        .query_row([], |row| row.get(0))?;
    match columns {
        0 => Ok(LEGACY_STAGED_COLS),
        4 => Ok(PRINCIPAL_STAGED_COLS),
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

fn projected_principal(
    row: &Row<'_>,
    user_index: usize,
    owner_index: usize,
) -> rusqlite::Result<crate::playback_principal::PlaybackPrincipal> {
    let owner: String = row.get(owner_index)?;
    let kind: String = row.get(owner_index + 1)?;
    let grant: Option<String> = row.get(owner_index + 2)?;
    let viewer: Option<String> = row.get(owner_index + 3)?;
    crate::playback_principal::PlaybackPrincipal::from_projection(
        &kind,
        row.get(user_index)?,
        grant.as_deref(),
        viewer.as_deref(),
        &owner,
    )
    .map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            owner_index,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

/// Exact immutable identity for an activation replay. Lease, progress,
/// publication, and update coordinates are deliberately absent: those are
/// monotone durable state which a replay must return, never restore from its
/// original input.
fn activation_route_matches(
    route: &MediaSessionRoute,
    activation: &MediaSessionActivation,
) -> bool {
    route.incarnation_id == activation.incarnation_id
        && route.session_id == activation.session_id
        && route.principal == activation.principal
        && route.playback_id == activation.playback_id
        && route.request_fingerprint == activation.request_fingerprint
        && route.owner_node_id == activation.owner_node_id
        && route.owner_epoch == 1
        && route.state == "active"
        && route.recipe_json == activation.recipe_json
        && route.response_json == activation.response_json
        && route.media_origin_ms == activation.media_origin_ms
}

fn valid_renewal(renewal: &MediaSessionRenewal) -> bool {
    valid_uuid(&renewal.incarnation_id)
        && renewal.owner_epoch > 0
        && (0..=MAX_MEDIA_MILLIS).contains(&renewal.produced_playable_through_ms)
        && (0..=renewal.produced_playable_through_ms).contains(&renewal.fetched_through_ms)
        && renewal.media_sequence >= 0
}

fn validate_takeover(takeover: &MediaSessionTakeover) -> Result<(), StoreError> {
    let valid = valid_uuid(&takeover.incarnation_id)
        && !takeover.expected_owner_node_id.is_empty()
        && takeover.expected_owner_node_id.len() <= 256
        && !takeover.next_owner_node_id.is_empty()
        && takeover.next_owner_node_id.len() <= 256
        && takeover.expected_owner_node_id != takeover.next_owner_node_id
        && takeover.expected_owner_epoch > 0
        && takeover.expected_owner_epoch < i64::MAX
        && takeover.lease_expires_at_ms > takeover.now_ms;
    if valid {
        Ok(())
    } else {
        Err(StoreError::Task(
            "invalid media-session takeover".to_owned(),
        ))
    }
}

fn apply_receiver_statements(
    conn: &rusqlite::Connection,
    statements: Vec<crate::store::sharing::Statement>,
) -> Result<bool, StoreError> {
    for (sql, values) in statements {
        let (sql, values) = crate::store::sharing::ordered(&sql, values)?;
        let values = values.into_iter().map(|value| match value {
            crate::store::sharing::Value::Integer(value) => rusqlite::types::Value::Integer(value),
            crate::store::sharing::Value::Text(value) => rusqlite::types::Value::Text(value),
        });
        if let Err(error) = conn.execute(&sql, rusqlite::params_from_iter(values)) {
            let error = StoreError::from(error);
            if crate::store::sharing_receiver_sessions::receiver_write_refused(&error) {
                return Ok(false);
            }
            return Err(error);
        }
    }
    Ok(true)
}

fn with_superseded_session_leases<T>(
    rebuilt: bool,
    now_ms: i64,
    owner: &rusqlite::types::Value,
    playback_id: &str,
    incarnation_id: &str,
    run: impl FnOnce(&str, &[&dyn rusqlite::ToSql]) -> T,
) -> T {
    let owner_column = if rebuilt { "owner_key" } else { "user_id" };
    run(
        &format!(
            "UPDATE job_leases
             SET expires_at_ms = CASE
                   WHEN job_leases.expires_at_ms < ?1 THEN job_leases.expires_at_ms ELSE ?1 END,
                 revision = job_leases.revision + 1, updated_at_ms = ?1
            FROM media_sessions AS session
            WHERE job_leases.resource = 'session:' || session.incarnation_id
              AND job_leases.revision < 9223372036854775807
              AND session.{owner_column} = ?2 AND session.playback_id = ?3
              AND session.incarnation_id != ?4 AND session.state = 'ended'
              AND session.updated_at_ms = ?1
              AND session.owner_node_id = job_leases.owner_node_id
              AND session.owner_epoch = job_leases.fence"
        ),
        params![now_ms, owner, playback_id, incarnation_id],
    )
}

#[cfg(test)]
#[test]
fn superseded_session_leases_seek_resource_keys() {
    let connection = rusqlite::Connection::open_in_memory().expect("session lease plan fixture");
    SqliteStore::migrate(&connection).expect("standalone session schema");
    let plan = with_superseded_session_leases(
        false,
        10,
        &rusqlite::types::Value::Integer(1),
        "playback",
        "replacement",
        |sql, values| {
            connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("session lease retirement prepares")
                .query_map(values, |row| row.get::<_, String>(3))
                .expect("lease plan rows")
                .collect::<Result<Vec<_>, _>>()
                .expect("lease plan details")
                .join("\n")
        },
    );
    assert!(
        plan.contains("SEARCH job_leases USING INDEX sqlite_autoindex_job_leases_1 (resource=?)")
            && !plan.contains("SCAN job_leases"),
        "{plan}"
    );
}

async fn activate_with_authority(
    store: &SqliteStore,
    activation: &MediaSessionActivation,
    authority: Option<&crate::sharing_source_sessions::SourceSessionWriteAuthority>,
    receiver: Option<&crate::sharing_receiver_sessions::ReceiverSessionWriteAuthority>,
    plex: Option<&crate::store::sharing_plex_sessions::PlexActivationStatements>,
    adaptive: Option<&crate::store::adaptive_resource_attempts::transactions::AdoptionPlan>,
) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
    if receiver.is_some() && plex.is_some() {
        return Err(crate::sharing::invalid());
    }
    if let Some(plan) = adaptive {
        if authority.is_some()
            || receiver.is_some()
            || plex.is_some()
            || activation != &plan.input.activation
        {
            return Err(StoreError::Task(
                "conflicting adaptive activation authority".into(),
            ));
        }
        validate_activation(activation)?;
        return crate::store::adaptive_resource_attempts::transactions::commit_adoption(
            store, plan,
        )
        .await;
    }
    let activation = activation.clone();
    let authority = authority.cloned();
    let receiver = receiver.cloned();
    let plex = plex.cloned();
    let now = crate::store::sharing::wall_clock_ms()?;
    store.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            if let Some(receiver) = receiver.as_ref() {
                let Some(guard) = crate::store::sharing_receiver_sessions::receiver_activation_guard(receiver, &activation, now)? else { return Ok(None); };
                if !apply_receiver_statements(&tx, vec![guard])? { return Ok(None); }
            }
            if let Some(plex) = plex.as_ref() {
                if !apply_receiver_statements(&tx, vec![plex.guard.clone()])? { return Ok(None); }
            }
            let rebuilt=route_projection(&tx)?==PRINCIPAL_ROUTE_COLS;
            let source=authority.is_some();
            if source && !rebuilt { return Ok(None); }
            let owner_value=if let Some(authority)=authority.as_ref() {
                let Some((sql,values))=crate::store::sharing_source_sessions::source_activation_guard(authority,&activation)? else { return Ok(None); };
                let (sql,values)=crate::store::sharing::ordered(&sql,values)?;
                let values=values.into_iter().map(|value|match value {
                    crate::store::sharing::Value::Integer(value)=>rusqlite::types::Value::Integer(value),
                    crate::store::sharing::Value::Text(value)=>rusqlite::types::Value::Text(value),
                });
                match tx.execute(&sql,rusqlite::params_from_iter(values)) {
                    Ok(0)=>{},
                    Ok(_)=>return Err(crate::sharing::invalid()),
                    Err(error)=>{
                        let error=StoreError::from(error);
                        if crate::store::sharing_source_sessions::source_write_refused(&error) { return Ok(None); }
                        return Err(error);
                    }
                }
                rusqlite::types::Value::Text(authority.assignment.binding.principal.owner_key())
            } else {
                let user_id=crate::store::local_media_principal_id(&activation.principal)?;
                if rebuilt && !tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",[user_id],|row|row.get::<_,bool>(0))? { return Ok(None); }
                rusqlite::types::Value::Integer(user_id)
            };
            let owner_predicate=|parameter| if source {format!("owner_key=?{parameter}")}else{local_owner_predicate(rebuilt,parameter)};
            let owner_1=owner_predicate(1);
            let owner_2=owner_predicate(2);
            let owner_4=owner_predicate(4);
            let owner_column=if rebuilt { "owner_key" } else { "user_id" };
            let extra_columns=if rebuilt { ", owner_key, principal_kind, share_grant_id, share_viewer_key" } else { "" };
            let extra_values_1=if source { ", ?1, 'sharing', substr(?1,7,36), substr(?1,44)" } else if rebuilt { ", ('local:' || ?1), 'local', NULL, NULL" } else { "" };
            let extra_values_3=if source { ", ?3, 'sharing', substr(?3,7,36), substr(?3,44)" } else if rebuilt { ", ('local:' || ?3), 'local', NULL, NULL" } else { "" };
            let user_value_1=if source {"NULL"} else {"?1"};
            let user_value_3=if source {"NULL"} else {"?3"};

            let lease_resource = format!("session:{}", activation.incarnation_id);
            // Reserved compatibility request ids must retain their exact live negotiation
            // inside this transaction, before an old start can supersede a newer pointer.
            if let Some(play_id) = activation.request_id.as_deref().and_then(|id| id.strip_prefix("jellyfin:")) {
                let admitted: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM jellyfin_plays WHERE play_id=?1 AND user_id=?2 AND playback_id=?3
                     AND ((state='pending' AND expires_at_ms>?4) OR (state='active' AND native_incarnation_id=?5))
                     AND json_extract(payload,'$.native_request_fingerprint')=?6
                     AND json_extract(payload,'$.source_origin_ms')=?7
                     AND EXISTS(SELECT 1 FROM jellyfin_login_tokens l JOIN tokens t ON t.token_hash=l.token_hash AND t.user_id=l.user_id
                       WHERE l.token_hash=jellyfin_plays.token_digest AND l.user_id=jellyfin_plays.user_id
                         AND l.device_digest=jellyfin_plays.device_digest AND l.client_family=jellyfin_plays.client_family)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.item_wire_id AND retired=0)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.file_wire_id AND retired=0)
                     AND lower(trim(COALESCE((SELECT value FROM settings WHERE key='compat.jellyfin.enabled'),''),char(9)||char(10)||char(11)||char(12)||char(13)||' ')) IN ('1','true','yes','on') AND (SELECT value FROM settings WHERE key='compat.jellyfin.generation')=json_extract(jellyfin_plays.payload,'$.switch_generation')",
                    params![play_id, activation.principal.local_user_id().unwrap_or(0), activation.playback_id, activation.now_ms,
                        activation.incarnation_id, activation.request_fingerprint, activation.media_origin_ms],
                    |row| row.get(0),
                )?;
                if admitted != 1 { tx.commit()?; return Ok(None); }
            }
            let current_pointer = tx
                .query_row(
                    &format!("SELECT current_incarnation_id FROM media_playback_pointers
                      WHERE {owner_1} AND playback_id = ?2"),
                    params![owner_value.clone(), activation.playback_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            if let Some(current) = current_pointer.as_deref() {
                let agrees = tx.query_row(
                    &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id=?1",
                        route_cols=route_projection(&tx)?), [current], route_from_row,
                ).optional()?.is_some_and(|route|
                    route.principal == activation.principal && route.playback_id == activation.playback_id);
                if !agrees { return Ok(None); }
            }
            if current_pointer.as_deref() == Some(activation.incarnation_id.as_str()) {
                let route = tx
                    .query_row(
                        &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                        [activation.incarnation_id.as_str()],
                        route_from_row,
                    )
                    .optional()?
                    .filter(|route| activation_route_matches(route, &activation));
                let Some(route) = route else {
                    tx.commit()?;
                    return Ok(None);
                };
                let predecessor = match activation
                    .expected_predecessor_incarnation_id
                    .as_deref()
                {
                    Some(incarnation_id) => tx
                        .query_row(
                            &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                            [incarnation_id],
                            route_from_row,
                        )
                        .optional()?.filter(|route|
                            route.principal == activation.principal && route.playback_id == activation.playback_id),
                    None => None,
                };
                if let Some(receiver) = receiver.as_ref() {
                    if !apply_receiver_statements(&tx, crate::store::sharing_receiver_sessions::receiver_activation_binding(receiver, &activation)?)? { return Ok(None); }
                }
                if let Some(plex) = plex.as_ref() {
                    if !apply_receiver_statements(&tx, plex.binding.clone())? { return Ok(None); }
                }
                tx.commit()?;
                return Ok(Some(MediaSessionActivationOutcome { route, predecessor }));
            }
            if let Some(request_id) = activation.request_id.as_deref() {
                let matches: i64 = tx.query_row(
                    &format!("SELECT COUNT(*) FROM media_session_requests
                      WHERE {owner_1} AND request_id = ?2 AND incarnation_id = ?3
                        AND request_fingerprint = ?4 AND playback_id = ?5
                        AND owner_node_id = ?6
                        AND ((state = 'starting' AND claim_expires_at_ms > ?7)
                          OR (state = 'resolved' AND response_json = ?8))
                        AND (COALESCE(json_type(?9, '$.library_channel'), 'null') = 'null' OR EXISTS (
                          SELECT 1 FROM library_channel_session_recipes
                           WHERE {owner_1} AND request_id = ?2 AND incarnation_id = ?3
                             AND recipe_json = ?9))"),
                    params![
                        owner_value.clone(),
                        request_id,
                        activation.incarnation_id,
                        activation.request_fingerprint,
                        activation.playback_id,
                        activation.owner_node_id,
                        activation.now_ms,
                        activation.response_json,
                        activation.recipe_json,
                    ],
                    |row| row.get(0),
                )?;
                if matches != 1 {
                    tx.commit()?;
                    return Ok(None);
                }
            }
            if activation.fence_predecessor {
                if current_pointer.as_deref()
                    != activation.expected_predecessor_incarnation_id.as_deref()
                {
                    tx.commit()?;
                    return Ok(None);
                }
                if let Some(predecessor) = activation.expected_predecessor_incarnation_id.as_deref()
                {
                    let predecessor_pending: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM media_sessions
                          WHERE incarnation_id = ?1 AND state = 'active'
                            AND publication_ready_at_ms != 0",
                        [predecessor],
                        |row| row.get(0),
                    )?;
                    if predecessor_pending != 0 {
                        tx.commit()?;
                        return Ok(None);
                    }
                }
            }
            let current: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_sessions
                  WHERE {owner_1} AND state IN ('starting', 'active')
                    AND lease_expires_at_ms > ?4
                    AND incarnation_id != ?2
                    AND incarnation_id != COALESCE((
                      SELECT current_incarnation_id FROM media_playback_pointers
                       WHERE {owner_1} AND playback_id = ?3), '')"),
                params![
                    owner_value.clone(),
                    activation.incarnation_id,
                    activation.playback_id,
                    activation.now_ms,
                ],
                |row| row.get(0),
            )?;
            if current >= MAX_CURRENT_PER_USER {
                tx.commit()?;
                return Ok(None);
            }
            let owner_current: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_sessions
                  WHERE owner_node_id = ?1 AND state = 'active'
                    AND lease_expires_at_ms > ?2 AND incarnation_id != ?3
                    AND incarnation_id != COALESCE((
                      SELECT current_incarnation_id FROM media_playback_pointers
                       WHERE {owner_4} AND playback_id = ?5), '')"),
                params![
                    activation.owner_node_id,
                    activation.now_ms,
                    activation.incarnation_id,
                    owner_value.clone(),
                    activation.playback_id,
                ],
                |row| row.get(0),
            )?;
            let session_rows: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_sessions
                  WHERE {owner_1} AND incarnation_id != ?2"),
                params![owner_value.clone(), activation.incarnation_id],
                |row| row.get(0),
            )?;
            if owner_current >= MAX_OWNED || session_rows >= MAX_SESSION_ROWS_PER_USER {
                tx.commit()?;
                return Ok(None);
            }
            let predecessor = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions
                          WHERE incarnation_id = (
                            SELECT current_incarnation_id FROM media_playback_pointers
                             WHERE {owner_1} AND playback_id = ?2)
                            AND incarnation_id != ?3 AND {owner_1} AND playback_id = ?2", route_cols = route_projection(conn)?),
                    params![
                        owner_value.clone(),
                        activation.playback_id,
                        activation.incarnation_id,
                    ],
                    route_from_row,
                )
                .optional()?;
            if tx.execute(
                "INSERT INTO job_leases
                    (resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms)
                 VALUES (?1, ?2, 1, 1, ?3, ?4)
                 ON CONFLICT(resource) DO UPDATE SET
                    expires_at_ms = excluded.expires_at_ms,
                    revision = job_leases.revision + 1,
                    updated_at_ms = excluded.updated_at_ms
                 WHERE job_leases.owner_node_id = excluded.owner_node_id
                   AND job_leases.fence = 1 AND job_leases.expires_at_ms > ?4
                   AND job_leases.revision < 9223372036854775807",
                params![
                    lease_resource,
                    activation.owner_node_id,
                    activation.lease_expires_at_ms,
                    activation.now_ms,
                ],
            )? != 1
            {
                tx.rollback()?;
                return Ok(None);
            }
            tx.execute(
                &format!("UPDATE media_sessions SET state = 'ended', terminal_reason = 'superseded', lease_expires_at_ms = ?1,
                        publication_ready_at_ms = ?5, updated_at_ms = ?1
                  WHERE incarnation_id = (SELECT current_incarnation_id
                    FROM media_playback_pointers WHERE {owner_2} AND playback_id = ?3)
                    AND incarnation_id != ?4 AND state != 'ended' AND {owner_2} AND playback_id = ?3"),
                params![
                    activation.now_ms,
                    owner_value.clone(),
                    activation.playback_id,
                    activation.incarnation_id,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                ],
            )?;
            tx.execute(
                &format!("DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session'
                    AND consumer_id IN (
                      SELECT incarnation_id FROM media_sessions
                       WHERE {owner_1} AND playback_id = ?2
                         AND incarnation_id != ?3 AND state = 'ended'
                         AND updated_at_ms = ?4)"),
                params![
                    owner_value.clone(),
                    activation.playback_id,
                    activation.incarnation_id,
                    activation.now_ms,
                ],
            )?;
            let lease_owner = if rebuilt && !source {
                rusqlite::types::Value::Text(activation.principal.owner_key())
            } else {
                owner_value.clone()
            };
            with_superseded_session_leases(
                rebuilt,
                activation.now_ms,
                &lease_owner,
                &activation.playback_id,
                &activation.incarnation_id,
                |sql, values| tx.execute(sql, values),
            )?;
            tx.execute(
                &format!("INSERT INTO media_sessions
                    (incarnation_id, session_id, user_id, playback_id, request_fingerprint,
                     owner_node_id, owner_epoch, lease_expires_at_ms, state, recipe_json,
                     response_json, produced_playable_through_ms, fetched_through_ms,
                     media_origin_ms, media_sequence, discontinuity_sequence,
                     publication_ready_at_ms, updated_at_ms, recovery_epoch{extra_columns})
                 VALUES (?1, ?2, {user_value_3}, ?4, ?5, ?6, 1, ?7, 'active', ?8, ?9,
                         0, 0, ?10, 0, 0, ?13, ?11, ?14{extra_values_3})
                 -- The epoch is written once, with the row. An idempotent
                 -- replay updates the lease and the response and deliberately
                 -- not this: a replay that re-minted the budget identity would
                 -- hand the same playback a second automatic recovery, which
                 -- is the one thing the ledger exists to refuse.
                 ON CONFLICT(incarnation_id) DO UPDATE SET
                    lease_expires_at_ms = excluded.lease_expires_at_ms,
                    response_json = excluded.response_json,
                    updated_at_ms = excluded.updated_at_ms
                 WHERE media_sessions.session_id = excluded.session_id
                   AND media_sessions.{owner_column} = excluded.{owner_column}
                   AND media_sessions.playback_id = excluded.playback_id
                   AND media_sessions.request_fingerprint = excluded.request_fingerprint
                   AND media_sessions.owner_node_id = excluded.owner_node_id
                   AND media_sessions.owner_epoch = 1 AND media_sessions.state = 'active'
                   AND EXISTS (SELECT 1 FROM job_leases
                     WHERE resource = ?12 AND owner_node_id = ?6 AND fence = 1
                       AND expires_at_ms = ?7 AND expires_at_ms > ?11)"),
                params![
                    activation.incarnation_id,
                    activation.session_id,
                    owner_value.clone(),
                    activation.playback_id,
                    activation.request_fingerprint,
                    activation.owner_node_id,
                    activation.lease_expires_at_ms,
                    activation.recipe_json,
                    activation.response_json,
                    activation.media_origin_ms,
                    activation.now_ms,
                    lease_resource,
                    activation.publication_ready_at_ms,
                    activation.recovery_epoch,
                ],
            )?;
            let route = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                    [activation.incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?;
            let Some(route) = route.filter(|route| activation_route_matches(route, &activation))
            else {
                tx.rollback()?;
                return Ok(None);
            };
            // The ask rides inside the pointer write, not in front of it.
            //
            // Everything else this transaction checks is a separate read plus
            // a Rust branch, which single-writer SQLite makes safe. This one
            // is written the other way round on purpose, because it is the
            // predicate whose replicated twin cannot be a read: the same
            // compare has to mean the same thing in a transaction that cannot
            // branch, and the two disagreeing is only discoverable during a
            // restore. `commit_media_session_preparation` learned this the
            // expensive way and carries the predicate inline for exactly this
            // reason.
            //
            // A refused ask therefore lands in the same place a lost pointer
            // race does: no rows, and the whole activation rolled back. The
            // upsert was previously unconditional and its result ignored, so
            // the row count is now what decides, and a pointer that did not
            // advance is a refusal rather than a silent success.
            //
            // The predicate is on the `SELECT` only, and deliberately not
            // repeated on the `ON CONFLICT` arm. A row that the `SELECT` does
            // not produce cannot conflict, so a second copy there is
            // unreachable — removing it changes no test, which is the reason
            // not to ship it: a guard no test can distinguish from its absence
            // reads as protection and provides none. The insert gate covers
            // both the first pointer for a playback and the replacement of an
            // existing one, and there is a case for each.
            let expected_desired_revision = activation.expected_desired_revision.unwrap_or(0);
            let pointer_advanced = tx.execute(
                &format!("INSERT INTO media_playback_pointers
                    (user_id, playback_id, current_incarnation_id, updated_at_ms,
                     desired_revision{extra_columns})
                 SELECT {user_value_1}, ?2, ?3, ?4,
                        -- Read here rather than passed in, so the row records
                        -- the ask that was current when it was written and a
                        -- null means the playback had none. A writer without
                        -- this column cannot produce anything but a null, which
                        -- is what the fence trigger keys on.
                        (SELECT revision FROM media_playback_desired
                          WHERE {owner_1} AND playback_id = ?2){extra_values_1}
                  WHERE (?5 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                          WHERE {owner_1} AND playback_id = ?2 AND revision != ?5))
                 ON CONFLICT({owner_column}, playback_id) DO UPDATE SET
                    current_incarnation_id = excluded.current_incarnation_id,
                    updated_at_ms = excluded.updated_at_ms,
                    desired_revision = excluded.desired_revision"),
                params![
                    owner_value.clone(),
                    activation.playback_id,
                    activation.incarnation_id,
                    activation.now_ms,
                    expected_desired_revision,
                ],
            )?;
            if pointer_advanced != 1 {
                tx.rollback()?;
                return Ok(None);
            }
            if let Some(local_user_id) = activation.principal.local_user_id() {
            tx.execute(
                crate::store::jellyfin_play::SUPERSEDE_AT_NATIVE_POINTER,
                params![local_user_id, activation.playback_id, activation.incarnation_id,
                    activation.now_ms.saturating_add(crate::store::jellyfin_play::JELLYFIN_TERMINAL_PLAY_TTL_MS),
                    activation.request_id.as_deref().unwrap_or("")],
            )?;
            }
            // Re-read inside the transaction instead of fabricating a
            // superseded result. Another first-writer terminal cause may have
            // won before activation; callers must project that durable cause
            // exactly, as the replicated implementation already does.
            let predecessor = match predecessor {
                Some(predecessor) => tx
                    .query_row(
                        &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                        [predecessor.incarnation_id.as_str()],
                        route_from_row,
                    )
                    .optional()?,
                None => None,
            };
            if let Some(receiver) = receiver.as_ref() {
                if !apply_receiver_statements(&tx, crate::store::sharing_receiver_sessions::receiver_activation_binding(receiver, &activation)?)? { return Ok(None); }
            }
            if let Some(plex) = plex.as_ref() {
                if !apply_receiver_statements(&tx, plex.binding.clone())? { return Ok(None); }
            }
            tx.commit()?;
            Ok(Some(MediaSessionActivationOutcome { route, predecessor }))
        })
        .await
}

#[async_trait]
impl MediaSessionStore for SqliteStore {
    async fn observe_candidate_recovery(
        &self,
        observation: &crate::store::CandidateRecoveryObservation,
        now_ms: i64,
    ) -> Result<Option<crate::store::CandidateRecoveryMemory>, StoreError> {
        if !observation.valid(now_ms) {
            return Ok(None);
        }
        let value = observation.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let scope = value.scope.key().expect("validated scope");
            tx.execute(
                crate::store::candidate_recovery::PRUNE_SQL,
                params![now_ms.saturating_sub(86_400_000)],
            )?;
            let r = &value.route;
            let s = &value.scope;
            let changed = tx.execute(
                crate::store::candidate_recovery::OBSERVE_SQL,
                params![
                    scope,
                    hex::encode(value.recipe_digest),
                    value.cause.as_str(),
                    value.event_id,
                    s.user_id,
                    s.playback_id,
                    s.recovery_epoch,
                    now_ms,
                    r.incarnation_id,
                    r.session_id,
                    r.owner_node_id,
                    r.owner_epoch,
                    r.recipe_json,
                    s.file_id,
                    s.source_size,
                    s.source_mtime,
                    i64::from(value.quality_step)
                ],
            )?;
            if changed == 0 {
                return Ok(None);
            }
            let recipes = {
                let mut statement = tx.prepare(crate::store::candidate_recovery::READ_SQL)?;
                let recipes = statement
                    .query_map(params![scope], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? == 1))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                recipes
            };
            tx.commit()?;
            Ok(Some(crate::store::candidate_recovery::memory(recipes)))
        })
        .await
    }

    async fn candidate_recovery_memory(
        &self,
        scope: &crate::store::CandidateRecoveryScope,
    ) -> Result<crate::store::CandidateRecoveryMemory, StoreError> {
        let Some(key) = scope.key() else {
            return Ok(crate::store::CandidateRecoveryMemory::default());
        };
        self.with_conn(move |conn| {
            let mut statement = conn.prepare(crate::store::candidate_recovery::READ_SQL)?;
            let recipes = statement
                .query_map(params![key], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? == 1))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(crate::store::candidate_recovery::memory(recipes))
        })
        .await
    }

    async fn claim_media_session_request_recording(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        request_fingerprint: &str,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
        claim_expires_at_ms: i64,
        desired: Option<&crate::domain::DesiredSelectionWrite<'_>>,
    ) -> Result<
        (
            MediaSessionRequestClaim,
            Option<crate::domain::DesiredOwnership>,
        ),
        StoreError,
    > {
        let user_id = crate::store::local_media_principal_id(principal)?;
        validate_claim(
            user_id,
            request_id,
            request_fingerprint,
            playback_id,
            incarnation_id,
            now_ms,
            claim_expires_at_ms,
        )?;
        if let Some(desired) = desired {
            validate_desired_selection(
                playback_id,
                desired.digest,
                desired.canonical_form,
                now_ms,
            )?;
            if desired.arrived_at_ms <= 0 {
                return Err(StoreError::Task("invalid desired selection".to_owned()));
            }
        }
        self.maintain_media_sessions(now_ms).await?;
        let request_id = request_id.to_owned();
        let request_fingerprint = request_fingerprint.to_ascii_lowercase();
        let playback_id = playback_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        let desired = desired.map(|desired| {
            (
                desired.digest.to_owned(),
                desired.canonical_form.to_owned(),
                desired.arrived_at_ms,
            )
        });
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            if rebuilt && !tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)", [user_id], |row| row.get::<_, bool>(0))? {
                return Ok((MediaSessionRequestClaim::Overloaded, None));
            }
            let owner_1 = local_owner_predicate(rebuilt, 1);
            let owner_4 = local_owner_predicate(rebuilt, 4);
            let existing = tx
                .query_row(
                    &format!("SELECT request_fingerprint, playback_id, state, incarnation_id, owner_node_id,
                            claim_expires_at_ms
                       FROM media_session_requests WHERE {owner_1} AND request_id = ?2"),
                    params![user_id, request_id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((
                fingerprint,
                existing_playback,
                state,
                existing_incarnation,
                owner,
                expires,
            )) = existing
            {
                let installed: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='media_resource_requests')",[],|row|row.get(0))?;
                let adaptive_held = installed && tx.query_row("SELECT EXISTS(SELECT 1 FROM media_resource_requests WHERE owner_key='local:'||?1 AND request_id=?2)",params![user_id,request_id],|row|row.get::<_,bool>(0))?;
                let outcome =
                    if fingerprint != request_fingerprint || existing_playback != playback_id {
                        MediaSessionRequestClaim::Conflict
                    } else if adaptive_held && state != "resolved" {
                        MediaSessionRequestClaim::InFlight { incarnation_id: existing_incarnation, owner_node_id: owner, claim_expires_at_ms: expires }
                    } else if state == "failed" || (state == "starting" && expires <= now_ms) {
                        let reacquired = tx.execute(
                            &format!("UPDATE media_session_requests
                            SET state = 'starting', claim_expires_at_ms = ?1,
                                incarnation_id = ?2, owner_node_id = NULL,
                                response_json = NULL, updated_at_ms = ?3
                          WHERE {owner_4} AND request_id = ?5
                            AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id)
                            AND (state = 'failed'
                              OR (state = 'starting' AND claim_expires_at_ms <= ?3))
                            AND request_fingerprint = ?6 AND playback_id = ?7
                            AND (SELECT COUNT(*) FROM media_session_requests
                                  WHERE {owner_4} AND state = 'starting'
                                    AND claim_expires_at_ms > ?3) < ?8
                            AND (SELECT COUNT(*) FROM media_sessions
                                  WHERE {owner_4} AND state IN ('starting', 'active')
                                    AND lease_expires_at_ms > ?3
                                    AND incarnation_id != COALESCE((
                                      SELECT current_incarnation_id FROM media_playback_pointers
                                       WHERE {owner_4} AND playback_id = ?7), '')) < ?9
                            AND (SELECT COUNT(*) FROM media_sessions
                                  WHERE {owner_4}) < ?10"),
                            params![
                                claim_expires_at_ms,
                                incarnation_id,
                                now_ms,
                                user_id,
                                request_id,
                                request_fingerprint,
                                playback_id,
                                MAX_IN_FLIGHT_PER_USER,
                                MAX_CURRENT_PER_USER,
                                MAX_SESSION_ROWS_PER_USER,
                            ],
                        )? == 1;
                        if reacquired {
                            MediaSessionRequestClaim::Acquired {
                                incarnation_id: incarnation_id.clone(),
                            }
                        } else {
                            MediaSessionRequestClaim::Overloaded
                        }
                    } else if state == "resolved" {
                        tx.query_row(
                            &format!(
                                "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                                route_cols = route_projection(conn)?
                            ),
                            [existing_incarnation.as_str()],
                            route_from_row,
                        )
                        .optional()?
                        .map(|route| {
                            if route.principal.local_user_id() == Some(user_id) {
                                MediaSessionRequestClaim::Resolved(Box::new(route))
                            } else {
                                MediaSessionRequestClaim::Conflict
                            }
                        })
                        .unwrap_or(MediaSessionRequestClaim::InFlight {
                            incarnation_id: existing_incarnation,
                            owner_node_id: owner,
                            claim_expires_at_ms: expires,
                        })
                    } else if state == "starting" {
                        MediaSessionRequestClaim::InFlight {
                            incarnation_id: existing_incarnation,
                            owner_node_id: owner,
                            claim_expires_at_ms: expires,
                        }
                    } else {
                        MediaSessionRequestClaim::Conflict
                    };
                let recorded = match (&outcome, desired.as_ref()) {
                    (MediaSessionRequestClaim::Acquired { .. }, Some((digest, canonical_form, arrived_at_ms))) => {
                        Some(record_claimed_selection(
                            &tx,
                            rebuilt,
                            user_id,
                            &playback_id,
                            digest,
                            canonical_form,
                            &request_id,
                            &incarnation_id,
                            now_ms,
                            *arrived_at_ms,
                        )?)
                    }
                    _ => None,
                };
                tx.commit()?;
                return Ok((outcome, recorded));
            }
            let in_flight: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_session_requests
                  WHERE {owner_1} AND state = 'starting' AND claim_expires_at_ms > ?2"),
                params![user_id, now_ms],
                |row| row.get(0),
            )?;
            let current: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_sessions
                  WHERE {owner_1} AND state IN ('starting', 'active')
                    AND lease_expires_at_ms > ?2
                    AND incarnation_id != COALESCE((
                      SELECT current_incarnation_id FROM media_playback_pointers
                       WHERE {owner_1} AND playback_id = ?3), '')"),
                params![user_id, now_ms, playback_id],
                |row| row.get(0),
            )?;
            let request_rows: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_session_requests WHERE {owner_1}"),
                [user_id],
                |row| row.get(0),
            )?;
            let session_rows: i64 = tx.query_row(
                &format!("SELECT COUNT(*) FROM media_sessions WHERE {owner_1}"),
                [user_id],
                |row| row.get(0),
            )?;
            if in_flight >= MAX_IN_FLIGHT_PER_USER
                || current >= MAX_CURRENT_PER_USER
                || request_rows >= MAX_REQUEST_ROWS_PER_USER
                || session_rows >= MAX_SESSION_ROWS_PER_USER
            {
                tx.commit()?;
                return Ok((MediaSessionRequestClaim::Overloaded, None));
            }
            tx.execute(
                if rebuilt { "INSERT INTO media_session_requests
                    (user_id, request_id, request_fingerprint, playback_id, state,
                     claim_expires_at_ms, incarnation_id, owner_node_id, response_json,
                     updated_at_ms, owner_key, principal_kind, share_grant_id, share_viewer_key)
                 VALUES (?1, ?2, ?3, ?4, 'starting', ?5, ?6, NULL, NULL, ?7, 'local:' || ?1, 'local', NULL, NULL)" } else { "INSERT INTO media_session_requests
                    (user_id, request_id, request_fingerprint, playback_id, state,
                     claim_expires_at_ms, incarnation_id, owner_node_id, response_json,
                     updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, 'starting', ?5, ?6, NULL, NULL, ?7)" },
                params![
                    user_id,
                    request_id,
                    request_fingerprint,
                    playback_id,
                    claim_expires_at_ms,
                    incarnation_id,
                    now_ms,
                ],
            )?;
            let recorded = desired
                .as_ref()
                .map(|(digest, canonical_form, arrived_at_ms)| {
                    record_claimed_selection(
                        &tx,
                        rebuilt,
                        user_id,
                        &playback_id,
                        digest,
                        canonical_form,
                        &request_id,
                        &incarnation_id,
                        now_ms,
                        *arrived_at_ms,
                    )
                })
                .transpose()?;
            tx.commit()?;
            Ok((MediaSessionRequestClaim::Acquired { incarnation_id }, recorded))
        })
        .await
    }

    async fn record_library_channel_session_recipe(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        recipe_json: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || request_id.is_empty()
            || request_id.len() > 128
            || !valid_uuid(incarnation_id)
            || !(2..=32 * 1024).contains(&recipe_json.len())
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid Library-channel session recipe".to_owned(),
            ));
        }
        let request_id = request_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        let recipe_json = recipe_json.to_owned();
        self.with_conn(move |conn| {
            let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
            let owner_1 = local_owner_predicate(rebuilt, 1);
            let (columns, values, conflict, owner_exists) = if rebuilt {
                ("owner_key, principal_kind, user_id, share_grant_id, share_viewer_key, request_id, incarnation_id, recipe_json, created_at_ms",
                 "'local:' || ?1, 'local', ?1, NULL, NULL, ?2, ?3, ?4, ?5", "owner_key, request_id", "EXISTS(SELECT 1 FROM users WHERE id=?1)")
            } else {
                ("user_id, request_id, incarnation_id, recipe_json, created_at_ms",
                 "?1, ?2, ?3, ?4, ?5", "user_id, request_id", "1")
            };
            Ok(conn.execute(
                &format!("INSERT INTO library_channel_session_recipes
                    ({columns})
                 SELECT {values}
                  WHERE EXISTS (SELECT 1 FROM media_session_requests
                    WHERE {owner_1} AND request_id = ?2 AND incarnation_id = ?3
                      AND state = 'starting' AND claim_expires_at_ms > ?5) AND {owner_exists}
                 ON CONFLICT({conflict}) DO UPDATE SET
                    incarnation_id = excluded.incarnation_id,
                    recipe_json = excluded.recipe_json,
                    created_at_ms = excluded.created_at_ms"),
                params![user_id, request_id, incarnation_id, recipe_json, now_ms],
            )? == 1)
        })
        .await
    }

    async fn assign_media_session_request_owner(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || request_id.is_empty()
            || request_id.len() > 128
            || !valid_uuid(incarnation_id)
            || owner_node_id.is_empty()
            || owner_node_id.len() > 256
        {
            return Err(StoreError::Task(
                "invalid media-session owner assignment".to_owned(),
            ));
        }
        let request_id = request_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        let owner_node_id = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
            let owner_3 = local_owner_predicate(rebuilt, 3);
            let owner_exists = if rebuilt {
                "EXISTS(SELECT 1 FROM users WHERE id=?3)"
            } else {
                "1"
            };
            Ok(conn.execute(
                &format!(
                    "UPDATE media_session_requests SET owner_node_id = ?1, updated_at_ms = ?2
                  WHERE {owner_3} AND request_id = ?4 AND incarnation_id = ?5
                    AND state = 'starting' AND claim_expires_at_ms > ?2
                    AND (owner_node_id IS NULL OR owner_node_id = ?1) AND {owner_exists}"
                ),
                params![owner_node_id, now_ms, user_id, request_id, incarnation_id],
            )? == 1)
        })
        .await
    }

    async fn activate_media_session(
        &self,
        activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        validate_activation(activation)?;
        activate_with_authority(self, activation, None, None, None, None).await
    }

    async fn activate_receiver_media_session(
        &self,
        authority: &crate::sharing_receiver_sessions::ReceiverSessionWriteAuthority,
        activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        validate_activation_shape(activation)?;
        if !activation
            .principal
            .local_user_id()
            .is_some_and(|id| id > 0)
        {
            return Err(crate::sharing::invalid());
        }
        activate_with_authority(self, activation, None, Some(authority), None, None).await
    }

    async fn activate_source_media_session(
        &self,
        authority: &crate::sharing_source_sessions::SourceSessionWriteAuthority,
        activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        validate_activation_shape(activation)?;
        if !matches!(
            activation.principal,
            crate::playback_principal::PlaybackPrincipal::Sharing { .. }
        ) {
            return Err(crate::sharing::invalid());
        }
        activate_with_authority(self, activation, Some(authority), None, None, None).await
    }

    async fn activate_plex_media_session(
        &self,
        authority: &crate::sharing_plex_sessions::PlexSessionWriteAuthority,
        activation: &MediaSessionActivation,
        row: &crate::sharing_plex_sessions::PlexSessionRow,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        validate_activation_shape(activation)?;
        if !activation
            .principal
            .local_user_id()
            .is_some_and(|id| id > 0)
        {
            return Err(crate::sharing::invalid());
        }
        let Some(plex) = crate::store::sharing_plex_sessions::plex_activation_statements(
            crate::store::sharing::Backend::sharing_is_replicated(self),
            authority,
            activation,
            row,
            members,
            crate::store::sharing::wall_clock_ms()?,
        )?
        else {
            return Ok(None);
        };
        activate_with_authority(self, activation, None, None, Some(&plex), None).await
    }

    async fn settle_media_session_activation(
        &self,
        activation: &MediaSessionActivation,
        settlement: MediaSessionActivationSettlement,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_activation(activation)?;
        if now_ms <= 0 {
            return Err(StoreError::Task(
                "invalid media-session activation settlement time".to_owned(),
            ));
        }
        let activation = activation.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt=route_projection(&tx)?==PRINCIPAL_ROUTE_COLS;
            let user_id=crate::store::local_media_principal_id(&activation.principal)?;
            if rebuilt && !tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
                [user_id],|row|row.get::<_,bool>(0))? { return Ok(None); }
            let owner_1=local_owner_predicate(rebuilt,1);
            let owner_2=local_owner_predicate(rebuilt,2);
            let owner_7=local_owner_predicate(rebuilt,7);

            let route = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                    [activation.incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?;
            match settlement {
                MediaSessionActivationSettlement::Confirm {
                    publication_ready_at_ms,
                } => {
                    let valid_publication = if activation
                        .expected_predecessor_incarnation_id
                        .is_some()
                    {
                        publication_ready_at_ms
                            >= now_ms.saturating_add(MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS)
                            && publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                    } else {
                        publication_ready_at_ms == 0
                    };
                    if !valid_publication {
                        return Err(StoreError::Task(
                            "invalid media-session activation confirmation".to_owned(),
                        ));
                    }
                    let current_pointer: Option<String> = tx
                        .query_row(
                            &format!("SELECT current_incarnation_id FROM media_playback_pointers
                              WHERE {owner_1} AND playback_id = ?2"),
                            params![crate::store::local_media_principal_id(&activation.principal)?, activation.playback_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if current_pointer.as_deref() != Some(activation.incarnation_id.as_str()) {
                        tx.commit()?;
                        return Ok(None);
                    }
                    if let Some(existing) = route.as_ref().filter(|route| {
                        activation_route_matches(route, &activation)
                            && route.publication_ready_at_ms
                                != MEDIA_SESSION_PUBLICATION_BLOCKED
                            // Same reasoning as the replicated twin: identity
                            // alone would return a boundary another
                            // confirmation of this incarnation committed.
                            && route.publication_ready_at_ms == publication_ready_at_ms
                    }) {
                        tx.commit()?;
                        return Ok(Some(existing.clone()));
                    }
                    let Some(route) = route.filter(|route| {
                        activation_route_matches(route, &activation)
                            && route.publication_ready_at_ms
                                == MEDIA_SESSION_PUBLICATION_BLOCKED
                            && route.lease_expires_at_ms == activation.lease_expires_at_ms
                            && route.lease_expires_at_ms > now_ms
                    }) else {
                        tx.commit()?;
                        return Ok(None);
                    };
                    if let Some(request_id) = activation.request_id.as_deref() {
                        let pending: i64 = tx.query_row(
                            &format!("SELECT COUNT(*) FROM media_session_requests
                              WHERE {owner_1} AND request_id = ?2 AND incarnation_id = ?3
                                AND request_fingerprint = ?4 AND playback_id = ?5
                                AND owner_node_id = ?6 AND state = 'starting'"),
                            params![
                                crate::store::local_media_principal_id(&activation.principal)?,
                                request_id,
                                activation.incarnation_id,
                                activation.request_fingerprint,
                                activation.playback_id,
                                activation.owner_node_id,
                            ],
                            |row| row.get(0),
                        )?;
                        if pending != 1 {
                            tx.rollback()?;
                            return Ok(None);
                        }
                    }
                    if tx.execute(
                        &format!("UPDATE media_sessions SET publication_ready_at_ms = ?1, updated_at_ms = ?2
                          WHERE incarnation_id = ?3 AND owner_node_id = ?4 AND owner_epoch = 1
                            AND state = 'active' AND publication_ready_at_ms = ?5
                            AND lease_expires_at_ms = ?6 AND lease_expires_at_ms > ?2
                            AND EXISTS (SELECT 1 FROM media_playback_pointers
                              WHERE {owner_7} AND playback_id = ?8
                                AND current_incarnation_id = ?3)"),
                        params![
                            publication_ready_at_ms,
                            now_ms,
                            activation.incarnation_id,
                            activation.owner_node_id,
                            MEDIA_SESSION_PUBLICATION_BLOCKED,
                            activation.lease_expires_at_ms,
                            crate::store::local_media_principal_id(&activation.principal)?,
                            activation.playback_id,
                        ],
                    )? != 1
                    {
                        tx.rollback()?;
                        return Ok(None);
                    }
                    let mut confirmed = route;
                    confirmed.publication_ready_at_ms = publication_ready_at_ms;
                    confirmed.updated_at_ms = now_ms;
                    tx.commit()?;
                    Ok(Some(confirmed))
                }
                MediaSessionActivationSettlement::Abandon => {
                    let exact_route = route
                        .as_ref()
                        .filter(|route| activation_route_matches(route, &activation));
                    if let Some(route) = exact_route {
                        let preserve = if activation.request_id.is_none() {
                            route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                        } else {
                            let request_state: Option<String> = tx
                                .query_row(
                                    &format!("SELECT state FROM media_session_requests
                                      WHERE {owner_1} AND request_id = ?2
                                        AND incarnation_id = ?3 AND request_fingerprint = ?4
                                        AND playback_id = ?5 AND owner_node_id = ?6"),
                                    params![
                                        crate::store::local_media_principal_id(&activation.principal)?,
                                        activation.request_id.as_deref().unwrap_or_default(),
                                        activation.incarnation_id,
                                        activation.request_fingerprint,
                                        activation.playback_id,
                                        activation.owner_node_id,
                                    ],
                                    |row| row.get(0),
                                )
                                .optional()?;
                            matches!(request_state.as_deref(), Some("resolved"))
                        };
                        if preserve {
                            tx.commit()?;
                            return Ok(Some(route.clone()));
                        }
                        if activation.request_id.is_some()
                            && !matches!(
                                tx.query_row(
                                    &format!("SELECT state FROM media_session_requests
                                      WHERE {owner_1} AND request_id = ?2
                                        AND incarnation_id = ?3 AND request_fingerprint = ?4
                                        AND playback_id = ?5 AND owner_node_id = ?6"),
                                    params![
                                        crate::store::local_media_principal_id(&activation.principal)?,
                                        activation.request_id.as_deref().unwrap_or_default(),
                                        activation.incarnation_id,
                                        activation.request_fingerprint,
                                        activation.playback_id,
                                        activation.owner_node_id,
                                    ],
                                    |row| row.get::<_, String>(0),
                                )
                                .optional()?,
                                Some(state) if state == "starting" || state == "failed"
                            )
                        {
                            tx.commit()?;
                            return Ok(None);
                        }
                    }
                    if let Some(request_id) = activation.request_id.as_deref() {
                        tx.execute(
                            &format!("UPDATE media_session_requests SET state = 'failed', response_json = NULL,
                                    claim_expires_at_ms = ?1, updated_at_ms = ?1
                              WHERE {owner_2} AND request_id = ?3 AND incarnation_id = ?4
                                AND request_fingerprint = ?5 AND playback_id = ?6
                                AND owner_node_id = ?7 AND state = 'starting'"),
                            params![
                                now_ms,
                                crate::store::local_media_principal_id(&activation.principal)?,
                                request_id,
                                activation.incarnation_id,
                                activation.request_fingerprint,
                                activation.playback_id,
                                activation.owner_node_id,
                            ],
                        )?;
                    }
                    if exact_route.is_some_and(|route| route.state == "active") {
                        tx.execute(
                            "UPDATE media_sessions SET state = 'ended', terminal_reason = 'replaced',
                                    lease_expires_at_ms = ?1,
                                    publication_ready_at_ms = ?4, updated_at_ms = ?1
                              WHERE incarnation_id = ?2 AND owner_node_id = ?3 AND owner_epoch = 1
                                AND state = 'active'",
                            params![
                                now_ms,
                                activation.incarnation_id,
                                activation.owner_node_id,
                                MEDIA_SESSION_PUBLICATION_BLOCKED,
                            ],
                        )?;
                        tx.execute(
                            &format!("DELETE FROM media_playback_pointers
                              WHERE {owner_1} AND playback_id = ?2
                                AND current_incarnation_id = ?3"),
                            params![
                                crate::store::local_media_principal_id(&activation.principal)?,
                                activation.playback_id,
                                activation.incarnation_id,
                            ],
                        )?;
                        tx.execute(
                            "UPDATE job_leases SET expires_at_ms = ?1, revision = revision + 1,
                                    updated_at_ms = ?1
                              WHERE resource = ?2 AND owner_node_id = ?3 AND fence = 1
                                AND revision < 9223372036854775807",
                            params![
                                now_ms,
                                format!("session:{}", activation.incarnation_id),
                                activation.owner_node_id,
                            ],
                        )?;
                        tx.execute(
                            "DELETE FROM cache_consumer_pins
                              WHERE consumer_kind = 'media_session' AND consumer_id = ?1",
                            [activation.incarnation_id.as_str()],
                        )?;
                    }
                    tx.commit()?;
                    Ok(None)
                }
            }
        })
        .await
    }

    async fn publish_media_session_activation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || request_id.is_empty()
            || request_id.len() > 128
            || !valid_uuid(incarnation_id)
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session activation publication".to_owned(),
            ));
        }
        let request_id = request_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            if rebuilt
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
                    [user_id],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(None);
            }
            let owner_1 = local_owner_predicate(rebuilt, 1);
            let owner_4 = local_owner_predicate(rebuilt, 4);
            let request_owner_1 = format!("request.{}", local_owner_predicate(rebuilt, 1));
            let route_owner_1 = format!("route.{}", local_owner_predicate(rebuilt, 1));

            let live_route = live_local_session_predicate(rebuilt, "route");
            if request_id.starts_with("jellyfin:") {
                let nonce = uuid::Uuid::new_v4().to_string();
                let changed = tx.execute(
                    crate::store::jellyfin_play::BIND_NATIVE_PUBLICATION,
                    params![user_id, request_id, incarnation_id, now_ms, nonce],
                )?;
                if changed != 1 {
                    tx.commit()?;
                    return Ok(None);
                }
                tx.execute(
                    crate::store::jellyfin_play::SUPERSEDE_NATIVE_PUBLICATION,
                    params![user_id, request_id, incarnation_id, now_ms, nonce],
                )?;
            }
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions route
                          WHERE {route_owner_1} AND route.incarnation_id = ?2
                            AND route.state = 'active' AND {live_route}
                            AND route.publication_ready_at_ms = 0
                            AND EXISTS (SELECT 1 FROM media_session_requests request
                              WHERE {request_owner_1} AND request.request_id = ?4
                                AND (request.state = 'resolved'
                                  OR (request.state = 'starting'
                                    AND route.lease_expires_at_ms > ?3))
                                AND request.incarnation_id = route.incarnation_id
                                AND request.request_fingerprint = route.request_fingerprint
                                AND request.playback_id = route.playback_id
                                AND (request.state = 'resolved'
                                  OR request.owner_node_id = route.owner_node_id))",
                        route_cols = route_projection(conn)?
                    ),
                    params![user_id, incarnation_id, now_ms, request_id],
                    route_from_row,
                )
                .optional()?;
            let Some(route) = route else {
                tx.commit()?;
                return Ok(None);
            };
            let changed = tx.execute(
                &format!(
                    "UPDATE media_session_requests SET state = 'resolved', response_json = ?1,
                        claim_expires_at_ms = ?2, updated_at_ms = ?3
                  WHERE {owner_4} AND request_id = ?5 AND incarnation_id = ?6
                    AND request_fingerprint = ?7 AND playback_id = ?8
                    AND owner_node_id = ?9 AND state = 'starting'"
                ),
                params![
                    route.response_json,
                    route.lease_expires_at_ms,
                    now_ms,
                    user_id,
                    request_id,
                    incarnation_id,
                    route.request_fingerprint,
                    route.playback_id,
                    route.owner_node_id,
                ],
            )?;
            if changed == 0 {
                let resolved: Option<String> = tx
                    .query_row(
                        &format!(
                            "SELECT state FROM media_session_requests
                          WHERE {owner_1} AND request_id = ?2
                            AND incarnation_id = ?3 AND request_fingerprint = ?4
                            AND playback_id = ?5"
                        ),
                        params![
                            user_id,
                            request_id,
                            incarnation_id,
                            route.request_fingerprint,
                            route.playback_id,
                        ],
                        |row| row.get(0),
                    )
                    .optional()?;
                if resolved.as_deref() != Some("resolved") {
                    tx.commit()?;
                    return Ok(None);
                }
            }
            tx.commit()?;
            Ok(Some(route))
        })
        .await
    }

    async fn complete_media_session_handoff(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        proof: MediaSessionProjectionCompletion,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id)
            || owner_node_id.is_empty()
            || owner_node_id.len() > 256
            || owner_epoch <= 0
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session handoff completion".to_owned(),
            ));
        }
        let incarnation_id = incarnation_id.to_owned();
        let owner_node_id = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let live_session = live_local_session_predicate(
                route_projection(&tx)? == PRINCIPAL_ROUTE_COLS, "media_sessions");
            match proof {
                MediaSessionProjectionCompletion::PredecessorAcknowledged => tx.execute(
                    &format!("UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = ?1
                      WHERE incarnation_id = ?2 AND owner_node_id = ?3 AND owner_epoch = ?4
                        AND state = 'active' AND {live_session} AND publication_ready_at_ms != 0"),
                    params![now_ms, incarnation_id, owner_node_id, owner_epoch],
                )?,
                MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                    expected_not_before_ms,
                } if expected_not_before_ms > 0
                    && expected_not_before_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                    && expected_not_before_ms <= now_ms =>
                {
                    tx.execute(
                        &format!("UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = ?1
                          WHERE incarnation_id = ?2 AND owner_node_id = ?3 AND owner_epoch = ?4
                            AND state = 'active' AND {live_session} AND publication_ready_at_ms = ?5"),
                        params![
                            now_ms,
                            incarnation_id,
                            owner_node_id,
                            owner_epoch,
                            expected_not_before_ms,
                        ],
                    )?
                }
                MediaSessionProjectionCompletion::SafetyBoundaryElapsed { .. } => {
                    return Err(StoreError::Task(
                        "invalid media-session handoff safety proof".to_owned(),
                    ));
                }
            };
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1 AND {live_session}",
                        route_cols = route_projection(conn)?
                    ),
                    [incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "active"
                        && route.publication_ready_at_ms == 0
                });
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn prepare_media_session(
        &self,
        preparation: &MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_preparation(preparation)?;
        let preparation = preparation.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let Some(route) = prepare_within(&tx, &preparation)? else {
                tx.rollback()?;
                return Ok(None);
            };
            tx.commit()?;
            Ok(Some(route))
        })
        .await
    }

    async fn seal_prepared_output(
        &self,
        seal: &crate::store::PreparedOutputSeal,
    ) -> Result<bool, StoreError> {
        let (sealed_recipe, sealed_response) = seal.sealed_json()?;
        let seal = seal.clone();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                crate::store::prepared_output::SEAL,
                params![
                    seal.already_complete,
                    seal.expected_recipe_json,
                    seal.expected_response_json,
                    seal.incarnation_id,
                    seal.session_id,
                    seal.user_id,
                    seal.playback_id,
                    seal.owner_node_id,
                    seal.owner_epoch,
                    seal.deadline_ms,
                    seal.now_ms,
                    seal.predecessor_incarnation_id,
                    seal.predecessor_owner_node_id,
                    seal.predecessor_owner_epoch,
                    sealed_recipe,
                    sealed_response,
                ],
            )? == 1)
        })
        .await
    }

    async fn prepared_output_sealed(
        &self,
        seal: &crate::store::PreparedOutputSeal,
    ) -> Result<bool, StoreError> {
        if !seal.already_complete {
            return Err(StoreError::Task(
                "only a complete seal can be confirmed by a read".into(),
            ));
        }
        let (sealed_recipe, sealed_response) = seal.sealed_json()?;
        let seal = seal.clone();
        self.with_conn(move |conn| {
            Ok(conn.query_row(
                crate::store::prepared_output::SEALED,
                params![
                    seal.already_complete,
                    seal.expected_recipe_json,
                    seal.expected_response_json,
                    seal.incarnation_id,
                    seal.session_id,
                    seal.user_id,
                    seal.playback_id,
                    seal.owner_node_id,
                    seal.owner_epoch,
                    seal.deadline_ms,
                    seal.now_ms,
                    seal.predecessor_incarnation_id,
                    seal.predecessor_owner_node_id,
                    seal.predecessor_owner_epoch,
                    sealed_recipe,
                    sealed_response,
                ],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
    }

    async fn record_desired_selection(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        digest: &str,
        canonical_form: &str,
        now_ms: i64,
    ) -> Result<crate::domain::DesiredOwnership, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        validate_desired_selection(playback_id, digest, canonical_form, now_ms)?;
        let owner_key = principal.owner_key();
        let playback_id = playback_id.to_owned();
        let digest = digest.to_owned();
        let canonical_form = canonical_form.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            // The revision advances only on a change of digest, and the
            // decision is made inside the transaction rather than by reading
            // first and writing after: two exchanges for the same playback can
            // otherwise both read revision 3 and both write 4, which turns a
            // monotone revision into a number two different asks share.
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            if rebuilt && !tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)", [user_id], |row| row.get::<_, bool>(0))? {
                return Err(StoreError::Task("media-session local owner no longer exists".into()));
            }

            let (columns, values, conflict) = if rebuilt {
                ("owner_key, principal_kind, user_id, share_grant_id, share_viewer_key, playback_id, revision, digest, canonical_form, updated_at_ms",
                 "?6, 'local', ?1, NULL, NULL, ?2, 1, ?3, ?4, ?5", "owner_key, playback_id")
            } else {
                ("user_id, playback_id, revision, digest, canonical_form, updated_at_ms",
                 "?1, ?2, 1, ?3, ?4, ?5", "user_id, playback_id")
            };
            let mut bindings = vec![
                rusqlite::types::Value::Integer(user_id),
                rusqlite::types::Value::Text(playback_id.clone()),
                rusqlite::types::Value::Text(digest.clone()),
                rusqlite::types::Value::Text(canonical_form.clone()),
                rusqlite::types::Value::Integer(now_ms),
            ];
            if rebuilt {
                bindings.push(rusqlite::types::Value::Text(owner_key));
            }
            tx.execute(
                &format!("INSERT INTO media_playback_desired
                     ({columns})
                 VALUES ({values})
                 ON CONFLICT({conflict}) DO UPDATE SET
                     revision = CASE
                         WHEN media_playback_desired.digest = excluded.digest
                             THEN media_playback_desired.revision
                         ELSE media_playback_desired.revision + 1
                     END,
                     digest = excluded.digest,
                     canonical_form = excluded.canonical_form,
                     updated_at_ms = CASE
                         WHEN media_playback_desired.digest = excluded.digest
                             THEN media_playback_desired.updated_at_ms
                         ELSE excluded.updated_at_ms
                     END"),
                rusqlite::params_from_iter(bindings),
            )?;
            let owned = desired_within(&tx, user_id, &playback_id)?
                .ok_or_else(|| StoreError::Database("desired selection vanished".into()))?;
            tx.commit()?;
            Ok(owned)
        })
        .await
    }

    async fn validation_playback_pointer_desired_revision(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<i64>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        let playback_id = playback_id.to_owned();
        self.with_conn(move |conn| {
            let owner = local_owner_predicate(route_projection(conn)? == PRINCIPAL_ROUTE_COLS, 1);
            let value: Option<Option<i64>> = conn
                .query_row(
                    &format!(
                        "SELECT desired_revision FROM media_playback_pointers
                      WHERE {owner} AND playback_id = ?2"
                    ),
                    params![user_id, playback_id],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(value.flatten())
        })
        .await
    }

    async fn validation_write_legacy_playback_pointer(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        // Exactly the statement a binary from before v49 emits: four columns,
        // no `desired_revision`, so the row arrives with a null there.
        let playback_id = playback_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        self.with_conn(move |conn| {
            conn.execute(
                "INSERT INTO media_playback_pointers
                    (user_id, playback_id, current_incarnation_id, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(user_id, playback_id) DO UPDATE SET
                    current_incarnation_id = excluded.current_incarnation_id,
                    updated_at_ms = excluded.updated_at_ms",
                params![user_id, playback_id, incarnation_id, now_ms],
            )?;
            Ok(())
        })
        .await
    }

    async fn desired_selection(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<crate::domain::DesiredOwnership>, StoreError> {
        if !principal.valid_admission_shape() {
            return Err(StoreError::Task(
                "invalid desired-selection principal".into(),
            ));
        }
        let principal = principal.clone();
        let playback_id = playback_id.to_owned();
        self.with_read(move |conn| {
            if route_projection(conn)? == LEGACY_ROUTE_COLS {
                return desired_within(
                    conn,
                    crate::store::local_media_principal_id(&principal)?,
                    &playback_id,
                );
            }
            conn.query_row(
                "SELECT revision, digest, canonical_form, updated_at_ms, owner_key,
                        principal_kind, user_id, share_grant_id, share_viewer_key
                   FROM media_playback_desired WHERE owner_key = ?1 AND playback_id = ?2",
                params![principal.owner_key(), playback_id],
                |row| {
                    let kind: String = row.get(5)?;
                    let grant: Option<String> = row.get(7)?;
                    let viewer: Option<String> = row.get(8)?;
                    let key: String = row.get(4)?;
                    let stored = crate::playback_principal::PlaybackPrincipal::from_projection(
                        &kind,
                        row.get(6)?,
                        grant.as_deref(),
                        viewer.as_deref(),
                        &key,
                    )
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                    Ok(crate::domain::DesiredOwnership {
                        principal: stored,
                        playback_id: playback_id.clone(),
                        revision: row.get(0)?,
                        digest: row.get(1)?,
                        canonical_form: row.get(2)?,
                        updated_at_ms: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
        })
        .await
    }

    async fn rejoin_media_session_preparation(
        &self,
        staged_incarnation_id: &str,
        preparation: &MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_preparation(preparation)?;
        if !valid_uuid(staged_incarnation_id) || staged_incarnation_id == preparation.incarnation_id
        {
            return Err(StoreError::Task(
                "invalid media-session preparation rejoin".to_owned(),
            ));
        }
        let staged_incarnation_id = staged_incarnation_id.to_owned();
        let preparation = preparation.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_1 = local_owner_predicate(rebuilt, 1);
            let existing = tx
                .query_row(
                    &format!(
                        "SELECT {} FROM media_session_preparations
                          WHERE {owner_1} AND playback_id = ?2",
                        staged_projection(&tx)?
                    ),
                    params![
                        crate::store::local_media_principal_id(&preparation.principal)?,
                        preparation.playback_id
                    ],
                    staged_from_row,
                )
                .optional()?;
            let exact_replay = existing.as_ref().is_some_and(|staged| {
                staged.staged_incarnation_id == preparation.incarnation_id
                    && staged.expected_predecessor_incarnation_id
                        == preparation.expected_predecessor_incarnation_id
            });
            if exact_replay {
                let binding: Option<String> = tx.query_row(
                    "SELECT cancellation_key FROM quality_preparation_owners WHERE staged_incarnation_id = ?1",
                    [preparation.incarnation_id.as_str()], |row| row.get(0)).optional()?;
                if binding.as_deref().unwrap_or("") != preparation.quality_cancellation_key.as_deref().unwrap_or("") {
                    return Ok(None);
                }
                if let Some(key) = preparation.quality_cancellation_key.as_ref() {
                    let cancelled: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = ?1)",
                        [key], |row| row.get(0))?;
                    if cancelled { return Ok(None); }
                }
                let route = tx
                    .query_row(
                        &format!(
                            "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                            route_cols = route_projection(conn)?
                        ),
                        [preparation.incarnation_id.as_str()],
                        route_from_row,
                    )
                    .optional()?
                    .filter(|route| preparation_route_matches(route, &preparation));
                tx.commit()?;
                return Ok(route);
            }
            let named_owns_slot = existing
                .as_ref()
                .is_some_and(|staged| staged.staged_incarnation_id == staged_incarnation_id);
            if !named_owns_slot {
                tx.rollback()?;
                return Ok(None);
            }
            let named_predecessor_matches = existing.as_ref().is_some_and(|staged| {
                staged.expected_predecessor_incarnation_id
                    == preparation.expected_predecessor_incarnation_id
            });
            if !named_predecessor_matches {
                tx.rollback()?;
                return Err(StoreError::Task(
                    "media-session rejoin replacement is no longer admissible".to_owned(),
                ));
            }
            let retired = abort_staged_generation(
                &tx,
                crate::store::local_media_principal_id(&preparation.principal)?,
                &preparation.playback_id,
                &staged_incarnation_id,
                preparation.now_ms,
            )?;
            if retired != 1 {
                tx.rollback()?;
                return Err(StoreError::Task(
                    "media-session rejoin replacement is no longer admissible".to_owned(),
                ));
            }
            let route = prepare_within(&tx, &preparation)?;
            // This is the same second-line predicate as explicit abort. SQL
            // ledger guards are the safety boundary; the projection prevents
            // a wrong named incarnation from being reported as a rejoin.
            let named_was_replaced = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [staged_incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .is_some_and(|route| {
                    route.state == "ended"
                        && route.terminal_reason.as_deref() == Some("replaced")
                        && route.principal == preparation.principal
                        && route.playback_id == preparation.playback_id
                });
            let Some(route) = route.filter(|_| named_was_replaced) else {
                tx.rollback()?;
                if named_owns_slot {
                    return Err(StoreError::Task(
                        "media-session rejoin replacement is no longer admissible".to_owned(),
                    ));
                }
                return Ok(None);
            };
            tx.commit()?;
            Ok(Some(route))
        })
        .await
    }

    async fn staged_media_session_for_playback(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<MediaSessionStagedGeneration>, StoreError> {
        if !principal.valid_admission_shape() || playback_id.is_empty() || playback_id.len() > 128 {
            return Err(StoreError::Task(
                "invalid staged media-session lookup".to_owned(),
            ));
        }
        let principal = principal.clone();
        let playback_id = playback_id.to_owned();
        self.with_read(move |conn| {
            let projection = staged_projection(conn)?;
            let (owner_column, owner) = if projection == PRINCIPAL_STAGED_COLS {
                (
                    "owner_key",
                    rusqlite::types::Value::Text(principal.owner_key()),
                )
            } else {
                (
                    "user_id",
                    rusqlite::types::Value::Integer(crate::store::local_media_principal_id(
                        &principal,
                    )?),
                )
            };
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {projection} FROM media_session_preparations
                          WHERE {owner_column} = ?1 AND playback_id = ?2"
                    ),
                    params![owner, playback_id],
                    staged_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn commit_media_session_preparation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        request: &MediaSessionPreparationCommitRequest,
    ) -> Result<Option<MediaSessionPreparationCommit>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || playback_id.is_empty()
            || playback_id.len() > 128
            || !valid_uuid(&request.staged_incarnation_id)
            || request.expected_predecessor_owner_node_id.is_empty()
            || request.expected_predecessor_owner_node_id.len() > 256
            || request.expected_predecessor_owner_epoch <= 0
            || request.now_ms <= 0
            || request.lease_expires_at_ms <= request.now_ms
            || request.control_receipt.as_ref().is_some_and(|receipt| {
                !valid_terminal_ack(receipt)
                    || receipt.owner_node_id != request.expected_predecessor_owner_node_id
                    || receipt.owner_epoch != request.expected_predecessor_owner_epoch
            })
        {
            return Err(StoreError::Task(
                "invalid media-session preparation commit".to_owned(),
            ));
        }
        let playback_id = playback_id.to_owned();
        let request = request.clone();
        self.with_conn(move |conn| {
            let staged_incarnation_id = request.staged_incarnation_id.as_str();
            let now_ms = request.now_ms;
            let lease_expires_at_ms = request.lease_expires_at_ms;
            let tx = conn.unchecked_transaction()?;
            let rebuilt=route_projection(&tx)?==PRINCIPAL_ROUTE_COLS;
            if rebuilt && !tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
                [user_id],|row|row.get::<_,bool>(0))? { return Ok(None); }
            let owner_1=local_owner_predicate(rebuilt,1);
            let owner_3=local_owner_predicate(rebuilt,3);
            let owner_4=local_owner_predicate(rebuilt,4);
            let owner_5=local_owner_predicate(rebuilt,5);
            let pointer_owner_1=format!("pointer.{}",local_owner_predicate(rebuilt,1));
            let predecessor_owner_3=format!("predecessor.{}",local_owner_predicate(rebuilt,3));
            let preparation_owner_3=format!("preparation.{}",local_owner_predicate(rebuilt,3));

            let staged = tx
                .query_row(
                    &format!(
                        "SELECT {} FROM media_session_preparations
                          WHERE {owner_1} AND playback_id = ?2
                            AND staged_incarnation_id = ?3",
                        staged_projection(&tx)?
                    ),
                    params![user_id, playback_id, staged_incarnation_id],
                    staged_from_row,
                )
                .optional()?;
            let Some(staged) = staged else {
                // Either it was never staged, or an earlier commit already
                // moved it. The replay is the pointer itself: if this
                // incarnation is what the pointer names, this exact commit
                // already happened and its outcome is the truthful answer.
                let route = tx
                    .query_row(
                        &format!("SELECT {route_cols} FROM media_sessions
                              WHERE incarnation_id = (SELECT current_incarnation_id
                                FROM media_playback_pointers
                                 WHERE {owner_1} AND playback_id = ?2)
                                AND incarnation_id = ?3", route_cols = route_projection(conn)?),
                        params![user_id, playback_id, staged_incarnation_id],
                        route_from_row,
                    )
                    .optional()?.filter(|route|
                        route.principal == (crate::playback_principal::PlaybackPrincipal::LocalUser{user_id})
                        && route.playback_id == playback_id);
                let control_receipt = if let Some(expected) = &request.control_receipt {
                    let receipt_route=tx.query_row(
                        &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id=?1",
                            route_cols=route_projection(&tx)?),[expected.incarnation_id.as_str()],route_from_row,
                    ).optional()?;
                    if receipt_route.as_ref().is_none_or(|route|
                        route.principal != (crate::playback_principal::PlaybackPrincipal::LocalUser{user_id})
                        || route.playback_id != playback_id || route.session_id != expected.session_id) {
                        tx.rollback()?;return Ok(None);
                    }
                    let stored = tx
                        .query_row(
                            "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                                    client_instance_id, sequence, request_fingerprint, response_json,
                                    expires_at_ms, updated_at_ms
                               FROM media_session_terminal_acks WHERE session_id = ?1",
                            [expected.session_id.as_str()],
                            terminal_ack_from_row,
                        )
                        .optional()?;
                    if stored.as_ref() != Some(expected) {
                        tx.rollback()?;
                        return Ok(None);
                    }
                    stored
                } else {
                    None
                };
                tx.commit()?;
                return Ok(route.map(|route| MediaSessionPreparationCommit {
                    route,
                    predecessor: None,
                    control_receipt,
                }));
            };
            let adaptive_claim = tx
                .query_row(attempts::VIEWER_COMMIT_SCHEMA, [], |row| row.get::<_, String>(0))?
                .eq("1")
                .then(|| {
                    let layout = if rebuilt {
                        attempt_schema::Layout::Principal
                    } else {
                        attempt_schema::Layout::Legacy
                    };
                    attempts::viewer_commit_claim(
                        layout,
                        attempt_schema::OutageFence::Standalone,
                        &staged,
                        &request,
                    )
                });
            let adaptive_pointer_guard = match &adaptive_claim {
                Some(claim) => {
                    tx.execute(&claim.open, [])?;
                    &claim.pointer_guard
                }
                None => "",
            };
            // The CAS this whole milestone exists for. The predecessor comes
            // from the ledger, never from a fresh read of the pointer: a
            // pointer that moved since the preparation means a newer player
            // generation is current, and reaping it would be the exact bug
            // that made a flag on `activate_media_session` unacceptable.
            let pointer_advanced = tx.execute(
                &format!("UPDATE media_playback_pointers
                    SET current_incarnation_id = ?1, updated_at_ms = ?2,
                        desired_revision = (SELECT revision FROM media_playback_desired
                          WHERE {owner_3} AND playback_id = ?4)
                  WHERE {owner_3} AND playback_id = ?4
                    AND current_incarnation_id = ?5
                    AND EXISTS (SELECT 1 FROM media_sessions predecessor
                      WHERE predecessor.incarnation_id = ?5
                        AND predecessor.owner_node_id = ?6
                        AND predecessor.owner_epoch = ?7
                        AND predecessor.state = 'active' AND {predecessor_owner_3}
                        AND (?9 IS NULL OR predecessor.session_id = ?9))
                    AND EXISTS (SELECT 1 FROM media_session_preparations preparation
                      WHERE {preparation_owner_3} AND preparation.playback_id = ?4
                        AND preparation.staged_incarnation_id = ?1
                        AND preparation.deadline_ms > ?2)
                    AND EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = ?1 AND {owner_3}
                        AND playback_id = ?4 AND state = 'active'
                        AND CASE WHEN json_valid(recipe_json) THEN
                          COALESCE(json_extract(recipe_json, '$.request.vod_copy_layout.kind'), '') NOT IN ('pending_v1', 'pending_encoded_v1')
                          ELSE TRUE END)
                    -- The ask has to still be the one this successor is for.
                    -- Carried in the CAS rather than checked before it, and
                    -- that placement is the behaviour: a stale ask makes this
                    -- update affect no rows, which drops into the same abort
                    -- branch a lost pointer race does. A successor built for
                    -- an ask the viewer has left is not a successor to keep —
                    -- its recipe is for the old ask and it can never
                    -- legitimately commit — so tearing it down and freeing the
                    -- slot is the outcome, not leaving it staged. Checking
                    -- earlier and returning made this backend keep the row
                    -- while the replicated twin tore it down, which the
                    -- three-voter lane caught.
                    AND NOT EXISTS (SELECT 1 FROM quality_preparation_owners owner
                      JOIN quality_cancellation_receipts receipt ON receipt.receipt_key = owner.cancellation_key
                      WHERE owner.staged_incarnation_id = ?1)
                    AND (?8 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                      WHERE {owner_3} AND playback_id = ?4 AND revision != ?8))
                    {adaptive_pointer_guard}"),
                params![
                    staged.staged_incarnation_id,
                    now_ms,
                    user_id,
                    playback_id,
                    staged.expected_predecessor_incarnation_id,
                    request.expected_predecessor_owner_node_id,
                    request.expected_predecessor_owner_epoch,
                    request.expected_desired_revision.unwrap_or(0),
                    request.control_receipt.as_ref().map(|receipt|receipt.session_id.as_str()),
                ],
            )?;
            if let Some(claim) = adaptive_claim {
                tx.execute(&claim.close, [])?;
            }
            if pointer_advanced != 1 {
                // A newer generation exists. Abort the staged successor rather
                // than reap it — see the trait doc; this branch is the reason
                // that doc is as long as it is.
                //
                // The same body an explicit abort runs, rather than a second
                // spelling of it: the first version of this branch ended the
                // row and dropped the ledger entry but left the successor's
                // cache pins and job lease behind, which is a divergence from
                // the replicated twin for the same input.
                let predecessor_still_owned = tx
                    .query_row(
                        &format!("SELECT 1 FROM media_playback_pointers pointer
                          JOIN media_sessions predecessor
                            ON predecessor.incarnation_id = pointer.current_incarnation_id
                         WHERE {pointer_owner_1} AND pointer.playback_id = ?2
                           AND pointer.current_incarnation_id = ?3
                           AND predecessor.owner_node_id = ?4
                           AND predecessor.owner_epoch = ?5"),
                        params![
                            user_id,
                            playback_id,
                            staged.expected_predecessor_incarnation_id,
                            request.expected_predecessor_owner_node_id,
                            request.expected_predecessor_owner_epoch,
                        ],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_some();
                let pointer_moved = tx
                    .query_row(
                        &format!("SELECT current_incarnation_id FROM media_playback_pointers
                          WHERE {owner_1} AND playback_id = ?2"),
                        params![user_id, playback_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()?
                    .as_deref()
                    != Some(staged.expected_predecessor_incarnation_id.as_str());
                if predecessor_still_owned || pointer_moved {
                    abort_staged_generation(
                        &tx,
                        user_id,
                        &playback_id,
                        &staged.staged_incarnation_id,
                        now_ms,
                    )?;
                }
                tx.commit()?;
                return Ok(None);
            }
            let (staged_owner, staged_epoch): (String, i64) = tx.query_row(
                "SELECT owner_node_id, owner_epoch FROM media_sessions WHERE incarnation_id = ?1",
                [staged.staged_incarnation_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let predecessor = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                    [staged.expected_predecessor_incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?;
            let predecessor=predecessor.filter(|route|
                route.principal == (crate::playback_principal::PlaybackPrincipal::LocalUser{user_id})
                && route.playback_id == playback_id);
            // The predecessor is not retired here. It is given a deadline and
            // otherwise left exactly as it was: state, cause, publication
            // readiness, lease, pins and `job_leases` all untouched, so it
            // keeps renewing and keeps serving the client that has not
            // finished switching yet.
            //
            // Retiring it in this transaction is what the three withdrawn
            // attempts were trying to stop doing, and each of them tried to
            // bound the resulting drain through something that already meant
            // something else — the playback pointer, which the viewer deletes
            // by closing the tab, or the session lease, which the owner's loop
            // reads as liveness. The deadline is the fact itself, written
            // down, and the owner acts on it from its own three-second tick.
            //
            // Only a row that is still active takes a deadline. A predecessor
            // some other writer already ended is finished, and giving a
            // finished row a drain deadline would ask the sweep to end it a
            // second time under a cause it did not earn.
            tx.execute(
                &format!("UPDATE media_sessions
                    SET drain_deadline_ms = ?1, updated_at_ms = ?2
                  WHERE incarnation_id = ?3 AND state != 'ended'
                    AND drain_deadline_ms IS NULL AND {owner_4}"),
                params![
                    now_ms.saturating_add(MEDIA_SESSION_DRAIN_MS),
                    now_ms,
                    staged.expected_predecessor_incarnation_id,
                    user_id,
                ],
            )?;
            // The successor stops being a candidate and starts being a
            // stream, so it stops carrying the candidate's clock. Both halves
            // move: the row, and the `job_leases` fence renewal reads.
            tx.execute(
                &format!("UPDATE media_sessions
                    SET lease_expires_at_ms = ?1, updated_at_ms = ?2
                  WHERE incarnation_id = ?3 AND state = 'active' AND {owner_4}"),
                params![lease_expires_at_ms, now_ms, staged.staged_incarnation_id,user_id],
            )?;
            tx.execute(
                &format!("UPDATE job_leases
                    SET expires_at_ms = ?1, revision = revision + 1, updated_at_ms = ?2
                  WHERE resource = ?3 AND owner_node_id = ?4 AND fence = ?6
                    AND revision < 9223372036854775807
                    AND EXISTS(SELECT 1 FROM media_sessions
                      WHERE ('session:' || incarnation_id)=job_leases.resource AND {owner_5})"),
                params![
                    lease_expires_at_ms,
                    now_ms,
                    format!("session:{}", staged.staged_incarnation_id),
                    staged_owner,
                    user_id,
                    staged_epoch,
                ],
            )?;
            tx.execute(
                &format!("DELETE FROM media_session_preparations
                  WHERE {owner_1} AND playback_id = ?2 AND staged_incarnation_id = ?3"),
                params![user_id, playback_id, staged.staged_incarnation_id],
            )?;
            if let Some(receipt) = &request.control_receipt {
                if receipt.incarnation_id != staged.expected_predecessor_incarnation_id {
                    tx.rollback()?;
                    return Ok(None);
                }
                tx.execute(
                    "INSERT OR IGNORE INTO media_session_terminal_acks
                        (incarnation_id, session_id, owner_node_id, owner_epoch,
                         client_instance_id, sequence, request_fingerprint, response_json,
                         expires_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        receipt.incarnation_id,
                        receipt.session_id,
                        receipt.owner_node_id,
                        receipt.owner_epoch,
                        receipt.client_instance_id,
                        receipt.sequence,
                        receipt.request_fingerprint,
                        receipt.response_json,
                        receipt.expires_at_ms,
                        receipt.updated_at_ms,
                    ],
                )?;
                let stored = tx
                    .query_row(
                        "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                                client_instance_id, sequence, request_fingerprint, response_json,
                                expires_at_ms, updated_at_ms
                           FROM media_session_terminal_acks WHERE session_id = ?1",
                        [receipt.session_id.as_str()],
                        terminal_ack_from_row,
                    )
                    .optional()?;
                if stored.as_ref() != Some(receipt) {
                    tx.rollback()?;
                    return Ok(None);
                }
            }
            // The exact post-commit projection: the route, and the pointer
            // that now names it. Derived from a re-read rather than from
            // `rows_affected`, so a replay reads the same as a first commit.
            let route = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions
                          WHERE incarnation_id = (SELECT current_incarnation_id
                            FROM media_playback_pointers
                             WHERE {owner_1} AND playback_id = ?2)
                            AND incarnation_id = ?3", route_cols = route_projection(conn)?),
                    params![user_id, playback_id, staged.staged_incarnation_id],
                    route_from_row,
                )
                .optional()?
                .filter(|route| route.state == "active"
                    && route.principal == (crate::playback_principal::PlaybackPrincipal::LocalUser{user_id})
                    && route.playback_id == playback_id);
            let Some(route) = route else {
                // Unreachable in practice: the pointer CAS above already
                // required the staged row to be `active`, and that branch
                // aborts. Kept because a projection that cannot be read back
                // must never commit — and a rollback here is the right
                // outcome, since it also restores the ledger row rather than
                // leaving a preparation half-consumed.
                tx.rollback()?;
                return Ok(None);
            };
            let predecessor = match predecessor {
                Some(previous) => tx
                    .query_row(
                        &format!("SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1", route_cols = route_projection(conn)?),
                        [previous.incarnation_id.as_str()],
                        route_from_row,
                    )
                    .optional()?,
                None => None,
            };
            let control_receipt = request.control_receipt.clone();
            tx.commit()?;
            Ok(Some(MediaSessionPreparationCommit {
                route,
                predecessor,
                control_receipt,
            }))
        })
        .await
    }

    async fn abort_media_session_preparation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        request: &MediaSessionPreparationAbortRequest,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || playback_id.is_empty()
            || playback_id.len() > 128
            || !valid_uuid(&request.staged_incarnation_id)
            || request.expected_predecessor_owner_node_id.is_empty()
            || request.expected_predecessor_owner_node_id.len() > 256
            || request.expected_predecessor_owner_epoch <= 0
            || request.now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session preparation abort".to_owned(),
            ));
        }
        let playback_id = playback_id.to_owned();
        let request = request.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_1 = local_owner_predicate(rebuilt, 1);
            let owner_column = if rebuilt { "owner_key" } else { "user_id" };
            let owner_value_1 = if rebuilt { "('local:' || ?1)" } else { "?1" };
            let staged = tx
                .query_row(
                    &format!(
                        "SELECT {} FROM media_session_preparations
                          WHERE {owner_1} AND playback_id = ?2
                            AND staged_incarnation_id = ?3",
                        staged_projection(&tx)?
                    ),
                    params![user_id, playback_id, request.staged_incarnation_id],
                    staged_from_row,
                )
                .optional()?;
            let authorized = match &staged {
                Some(staged) => {
                    let pointer_owner_matches = tx
                        .query_row(
                            &format!("SELECT 1 FROM media_playback_pointers pointer
                              JOIN media_sessions predecessor
                                ON predecessor.incarnation_id = pointer.current_incarnation_id
                                AND predecessor.{owner_column} = pointer.{owner_column}
                             WHERE pointer.{owner_column} = {owner_value_1} AND pointer.playback_id = ?2
                               AND pointer.current_incarnation_id = ?3
                               AND predecessor.owner_node_id = ?4
                               AND predecessor.owner_epoch = ?5"),
                            params![
                                user_id,
                                playback_id,
                                staged.expected_predecessor_incarnation_id,
                                request.expected_predecessor_owner_node_id,
                                request.expected_predecessor_owner_epoch,
                            ],
                            |_| Ok(()),
                        )
                        .optional()?
                        .is_some();
                    let pointer_moved = tx
                        .query_row(
                            &format!("SELECT current_incarnation_id FROM media_playback_pointers
                              WHERE {owner_1} AND playback_id = ?2"),
                            params![user_id, playback_id],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?
                        .as_deref()
                        != Some(staged.expected_predecessor_incarnation_id.as_str());
                    pointer_owner_matches || pointer_moved
                }
                None => true,
            };
            if authorized {
                abort_staged_generation(
                    &tx,
                    user_id,
                    &playback_id,
                    &request.staged_incarnation_id,
                    request.now_ms,
                )?;
            }
            // The predicate is a second line, not the first: every write above
            // is itself ledger-gated. This reports success only for a row that
            // is ended, carries the abort's own terminal cause, and belongs to
            // the playback the caller named.
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [request.staged_incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| {
                    route.state == "ended"
                        && route.terminal_reason.as_deref() == Some("replaced")
                        && route.principal
                            == (crate::playback_principal::PlaybackPrincipal::LocalUser { user_id })
                        && route.playback_id == playback_id
                });
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn arm_media_session_handoff(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        publication_ready_at_ms: i64,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id)
            || owner_node_id.is_empty()
            || owner_node_id.len() > 256
            || owner_epoch <= 0
            || publication_ready_at_ms
                < now_ms.saturating_add(MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS)
            || publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session handoff arming".to_owned(),
            ));
        }
        let incarnation_id = incarnation_id.to_owned();
        let owner_node_id = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_column = if rebuilt { "owner_key" } else { "user_id" };
            let live_session = live_local_session_predicate(rebuilt, "media_sessions");
            tx.execute(
                &format!("UPDATE media_sessions SET publication_ready_at_ms = ?1, updated_at_ms = ?2
                  WHERE incarnation_id = ?3 AND owner_node_id = ?4 AND owner_epoch = ?5
                    AND state = 'active' AND {live_session} AND publication_ready_at_ms = ?6
                    AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE request.{owner_column} = media_sessions.{owner_column}
                        AND request.incarnation_id = media_sessions.incarnation_id
                        AND request.state = 'starting')"),
                params![
                    publication_ready_at_ms,
                    now_ms,
                    incarnation_id,
                    owner_node_id,
                    owner_epoch,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                ],
            )?;
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1 AND {live_session}",
                        route_cols = route_projection(conn)?
                    ),
                    [incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "active"
                        && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                });
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn arm_media_session_terminal_projection(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        projection_safe_at_ms: i64,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id)
            || owner_node_id.is_empty()
            || owner_node_id.len() > 256
            || owner_epoch <= 0
            || projection_safe_at_ms < now_ms.saturating_add(MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS)
            || projection_safe_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session terminal projection arming".to_owned(),
            ));
        }
        let incarnation_id = incarnation_id.to_owned();
        let owner_node_id = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "UPDATE media_sessions SET publication_ready_at_ms = ?1, updated_at_ms = ?2
                  WHERE incarnation_id = ?3 AND owner_node_id = ?4 AND owner_epoch = ?5
                    AND state = 'ended' AND publication_ready_at_ms = ?6",
                params![
                    projection_safe_at_ms,
                    now_ms,
                    incarnation_id,
                    owner_node_id,
                    owner_epoch,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                ],
            )?;
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "ended"
                        && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                });
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn complete_media_session_terminal_projection(
        &self,
        incarnation_id: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        proof: MediaSessionProjectionCompletion,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id)
            || owner_node_id.is_empty()
            || owner_node_id.len() > 256
            || owner_epoch <= 0
            || now_ms <= 0
        {
            return Err(StoreError::Task(
                "invalid media-session terminal projection completion".to_owned(),
            ));
        }
        let incarnation_id = incarnation_id.to_owned();
        let owner_node_id = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            match proof {
                MediaSessionProjectionCompletion::PredecessorAcknowledged => tx.execute(
                    "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = ?1
                      WHERE incarnation_id = ?2 AND owner_node_id = ?3 AND owner_epoch = ?4
                        AND state = 'ended' AND publication_ready_at_ms != 0",
                    params![now_ms, incarnation_id, owner_node_id, owner_epoch],
                )?,
                MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                    expected_not_before_ms,
                } if expected_not_before_ms > 0
                    && expected_not_before_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                    && expected_not_before_ms <= now_ms =>
                {
                    tx.execute(
                        "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = ?1
                          WHERE incarnation_id = ?2 AND owner_node_id = ?3 AND owner_epoch = ?4
                            AND state = 'ended' AND publication_ready_at_ms = ?5",
                        params![
                            now_ms,
                            incarnation_id,
                            owner_node_id,
                            owner_epoch,
                            expected_not_before_ms,
                        ],
                    )?
                }
                MediaSessionProjectionCompletion::SafetyBoundaryElapsed { .. } => {
                    return Err(StoreError::Task(
                        "invalid media-session terminal projection safety proof".to_owned(),
                    ));
                }
            };
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [incarnation_id.as_str()],
                    route_from_row,
                )
                .optional()?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "ended"
                        && route.publication_ready_at_ms == 0
                });
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn media_session_request_progress(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
    ) -> Result<Option<crate::domain::MediaSessionRequestProgress>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0 || request_id.is_empty() || request_id.len() > 128 {
            return Ok(None);
        }
        let request_id = request_id.to_owned();
        self.with_read(move |conn| {
            let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
            let owner_1 = local_owner_predicate(rebuilt, 1);
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT state, incarnation_id, claim_expires_at_ms
                           FROM media_session_requests WHERE {owner_1} AND request_id = ?2"
                    ),
                    params![user_id, request_id],
                    |row| {
                        Ok(crate::domain::MediaSessionRequestProgress {
                            state: row.get(0)?,
                            incarnation_id: row.get(1)?,
                            claim_expires_at_ms: row.get(2)?,
                        })
                    },
                )
                .optional()?)
        })
        .await
    }

    async fn fail_media_session_request(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        request_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if user_id <= 0
            || request_id.is_empty()
            || request_id.len() > 128
            || !valid_uuid(incarnation_id)
        {
            return Err(StoreError::Task("invalid media-session failure".to_owned()));
        }
        let request_id = request_id.to_owned();
        let incarnation_id = incarnation_id.to_owned();
        self.with_conn(move |conn| {
            let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
            let owner_2 = local_owner_predicate(rebuilt, 2);
            Ok(conn.execute(
                &format!(
                    "UPDATE media_session_requests SET state = 'failed', claim_expires_at_ms = ?1,
                        updated_at_ms = ?1
                  WHERE {owner_2} AND request_id = ?3 AND incarnation_id = ?4
                    AND state = 'starting'"
                ),
                params![now_ms, user_id, request_id, incarnation_id],
            )? == 1)
        })
        .await
    }

    async fn media_session_route(
        &self,
        session_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(session_id) {
            return Ok(None);
        }
        let session_id = session_id.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE session_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [session_id],
                    route_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn media_session_route_by_incarnation(
        &self,
        incarnation_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id) {
            return Ok(None);
        }
        let incarnation_id = incarnation_id.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [incarnation_id],
                    route_from_row,
                )
                .optional()?)
        })
        .await
    }

    async fn media_session_route_for_playback(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !principal.valid_admission_shape()
            || playback_id.is_empty()
            || playback_id.len() > 128
            || playback_id
                .bytes()
                .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
        {
            return Err(StoreError::Task(
                "invalid media-session playback route".to_owned(),
            ));
        }
        let playback_id = playback_id.to_owned();
        let principal = principal.clone();
        self.with_read(move |conn| {
            let projection = route_projection(conn)?;
            let (owner_column, owner) = if projection == PRINCIPAL_ROUTE_COLS {
                (
                    "owner_key",
                    rusqlite::types::Value::Text(principal.owner_key()),
                )
            } else {
                (
                    "user_id",
                    rusqlite::types::Value::Integer(crate::store::local_media_principal_id(
                        &principal,
                    )?),
                )
            };
            let route = conn
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions
                          WHERE incarnation_id = (SELECT current_incarnation_id
                            FROM media_playback_pointers
                            WHERE {owner_column} = ?1 AND playback_id = ?2)
                            AND {owner_column} = ?1",
                        route_cols = projection
                    ),
                    params![owner, playback_id],
                    route_from_row,
                )
                .optional()?;
            Ok(route.filter(|route| route.principal == principal))
        })
        .await
    }

    async fn bind_continuous_family(
        &self,
        generation: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        description: &crate::store::ContinuousFamilyDescription,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let json = crate::store::continuous_family::encode(
            description,
            generation,
            owner_node_id,
            owner_epoch,
            now_ms,
        )?;
        let generation = generation.to_owned();
        let owner = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                crate::store::continuous_family::BIND,
                params![json, generation, owner, owner_epoch, now_ms],
            )? == 1)
        })
        .await
    }

    async fn quality_ledger(
        &self,
        generation: &str,
    ) -> Result<Option<crate::store::QualityLedgerSnapshot>, StoreError> {
        let generation = generation.to_owned();
        self.with_read(move |conn| {
            let sql = format!(
                "SELECT {} FROM continuous_quality_ledgers WHERE generation = ?1",
                crate::store::quality_ledger::COLUMNS
            );
            let raw = conn
                .query_row(&sql, [generation], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })
                .optional()?;
            raw.map(|(owner, epoch, revision, json, updated)| {
                crate::store::quality_ledger::decode_snapshot(owner, epoch, revision, json, updated)
            })
            .transpose()
        })
        .await
    }

    async fn quality_reserved_intervals(
        &self,
        rendition_id: &str,
    ) -> Result<Vec<crate::playback::continuous_quality::QualityInterval>, StoreError> {
        let rendition = rendition_id.to_owned();
        self.with_read(move |conn| {
            let mut statement = conn.prepare(crate::store::quality_ledger::RESERVED_INTERVALS)?;
            let values = statement
                .query_map([&rendition], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            crate::store::quality_ledger::decode_reserved_intervals(values, &rendition)
        })
        .await
    }

    async fn write_quality_ledger(
        &self,
        ledger: &crate::playback::continuous_quality::QualityLedger,
        owner_node_id: &str,
        expected_revision: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let json = crate::store::quality_ledger::encode_write(
            ledger,
            owner_node_id,
            expected_revision,
            now_ms,
        )?;
        let generation = ledger.generation.clone();
        let attachment = ledger.attachment.attachment_id.clone();
        let epoch = i64::try_from(ledger.control_epoch)
            .map_err(|error| StoreError::Task(error.to_string()))?;
        let owner = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            Ok(conn.execute(
                crate::store::quality_ledger::WRITE,
                params![
                    generation,
                    owner,
                    epoch,
                    expected_revision,
                    attachment,
                    json,
                    now_ms
                ],
            )? == 1)
        })
        .await
    }

    async fn write_terminal_quality_transition(
        &self,
        expected: &crate::store::QualityLedgerSnapshot,
        request: &crate::playback::continuous_quality::QualityTransitionRequest,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<Option<crate::playback::continuous_quality::QualityTransitionReceipt>, StoreError>
    {
        let reduced = crate::store::quality_ledger::reduce_terminal_write(
            expected,
            request,
            owner_node_id,
            now_ms,
        )?;
        let generation = request.generation.clone();
        let attachment = request.attachment.attachment_id.clone();
        let revision = expected.revision;
        let owner = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let applied = conn.execute(
                crate::store::quality_ledger::TERMINAL_WRITE,
                params![
                    owner,
                    reduced.epoch,
                    revision,
                    reduced.json,
                    now_ms,
                    generation,
                    attachment,
                    reduced.previous_json
                ],
            )?;
            Ok((applied == 1).then_some(reduced.receipt))
        })
        .await
    }

    async fn request_quality_cancellation(
        &self,
        receipt: &crate::store::QualityCancellationReceipt,
    ) -> Result<Option<crate::store::QualityCancellationReceipt>, StoreError> {
        if !receipt.valid_request() {
            return Err(StoreError::Task("invalid quality cancellation".into()));
        }
        let receipt = receipt.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                crate::store::quality_cancellation::PRUNE_SUPERSEDED_CANCELLATIONS,
                params![
                    receipt.generation,
                    receipt.session_id,
                    receipt.owner_node_id,
                    receipt.owner_epoch,
                    receipt.created_at_ms,
                    receipt.client_instance_id,
                    receipt.lifetime_id,
                    receipt.recipe_revision
                ],
            )?;
            tx.execute(
                crate::store::quality_cancellation::INSERT_CANCELLATION,
                params![
                    receipt.receipt_key,
                    receipt.generation,
                    receipt.session_id,
                    receipt.owner_node_id,
                    receipt.owner_epoch,
                    receipt.client_instance_id,
                    receipt.lifetime_id,
                    receipt.recipe_revision,
                    receipt.accepted_sequence,
                    receipt.created_at_ms
                ],
            )?;
            let sql = format!(
                "SELECT {} FROM quality_cancellation_receipts WHERE receipt_key = ?1",
                crate::store::quality_cancellation::CANCELLATION_COLS
            );
            let stored = tx
                .query_row(&sql, [&receipt.receipt_key], quality_cancellation_from_row)
                .optional()?;
            tx.commit()?;
            Ok(stored.filter(|stored| stored.same_request(&receipt)))
        })
        .await
    }

    async fn quality_cancellation_receipt(
        &self,
        receipt_key: &str,
    ) -> Result<Option<crate::store::QualityCancellationReceipt>, StoreError> {
        if receipt_key.len() != 64 {
            return Ok(None);
        }
        let key = receipt_key.to_owned();
        self.with_read(move |conn| {
            let sql = format!(
                "SELECT {} FROM quality_cancellation_receipts WHERE receipt_key = ?1",
                crate::store::quality_cancellation::CANCELLATION_COLS
            );
            Ok(conn
                .query_row(&sql, [key], quality_cancellation_from_row)
                .optional()?)
        })
        .await
    }

    async fn settle_quality_cancellation(
        &self,
        receipt_key: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let key = receipt_key.to_owned();
        let owner = owner_node_id.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                crate::store::quality_cancellation::SETTLE_CANCELLATION,
                params![now_ms, key, owner, owner_epoch],
            )?;
            let settled = tx.query_row(
                crate::store::quality_cancellation::CANCELLATION_SETTLED_FOR,
                params![key, owner, owner_epoch],
                |row| row.get(0),
            )?;
            tx.commit()?;
            Ok(settled)
        })
        .await
    }

    async fn quality_intent_cancelled(
        &self,
        generation: &str,
        client_instance_id: &str,
        lifetime_id: &str,
        recipe_revision: i64,
    ) -> Result<bool, StoreError> {
        let generation = generation.to_owned();
        let client = client_instance_id.to_owned();
        let lifetime = lifetime_id.to_owned();
        self.with_read(move |conn| Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM quality_cancellation_receipts
            WHERE generation = ?1 AND client_instance_id = ?2 AND lifetime_id = ?3 AND recipe_revision = ?4)",
            params![generation, client, lifetime, recipe_revision], |row| row.get(0))?)).await
    }

    async fn record_media_session_terminal_ack(
        &self,
        acknowledgement: &MediaSessionTerminalAck,
    ) -> Result<bool, StoreError> {
        if !valid_terminal_ack(acknowledgement) {
            return Err(StoreError::Task(
                "invalid media-session terminal acknowledgement".to_owned(),
            ));
        }
        let acknowledgement = acknowledgement.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let owner_column = if route_projection(&tx)? == PRINCIPAL_ROUTE_COLS { "owner_key" } else { "user_id" };
            tx.execute(
                "INSERT OR IGNORE INTO media_session_terminal_acks
                    (incarnation_id, session_id, owner_node_id, owner_epoch,
                     client_instance_id, sequence, request_fingerprint, response_json,
                     expires_at_ms, updated_at_ms)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10
                   WHERE EXISTS (SELECT 1 FROM media_sessions
                     WHERE incarnation_id = ?1 AND session_id = ?2
                       AND owner_node_id = ?3 AND owner_epoch = ?4
                       AND state IN ('active', 'ended'))",
                params![
                    acknowledgement.incarnation_id.as_str(),
                    acknowledgement.session_id.as_str(),
                    acknowledgement.owner_node_id.as_str(),
                    acknowledgement.owner_epoch,
                    acknowledgement.client_instance_id.as_str(),
                    acknowledgement.sequence,
                    acknowledgement.request_fingerprint.as_str(),
                    acknowledgement.response_json.as_str(),
                    acknowledgement.expires_at_ms,
                    acknowledgement.updated_at_ms,
                ],
            )?;
            let stored = tx
                .query_row(
                    "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                            client_instance_id, sequence, request_fingerprint, response_json,
                            expires_at_ms, updated_at_ms
                       FROM media_session_terminal_acks WHERE session_id = ?1",
                    [acknowledgement.session_id.as_str()],
                    terminal_ack_from_row,
                )
                .optional()?;
            let exact = stored.as_ref() == Some(&acknowledgement);
            if exact {
                let lease_resource = format!("session:{}", acknowledgement.incarnation_id);
                tx.execute(
                    "UPDATE media_sessions SET state = 'ended',
                            terminal_reason = COALESCE(terminal_reason, 'deleted'), lease_expires_at_ms = ?1,
                            publication_ready_at_ms = 0, updated_at_ms = ?1
                      WHERE incarnation_id = ?2 AND session_id = ?3
                        AND owner_node_id = ?4 AND owner_epoch = ?5
                        AND state IN ('active', 'ended')
                        AND EXISTS (SELECT 1 FROM media_session_terminal_acks
                          WHERE session_id = ?3 AND incarnation_id = ?2
                            AND owner_node_id = ?4 AND owner_epoch = ?5
                            AND client_instance_id = ?6 AND sequence = ?7
                            AND request_fingerprint = ?8 AND response_json = ?9
                            AND expires_at_ms = ?10 AND updated_at_ms = ?1)",
                    params![
                        acknowledgement.updated_at_ms,
                        acknowledgement.incarnation_id,
                        acknowledgement.session_id,
                        acknowledgement.owner_node_id,
                        acknowledgement.owner_epoch,
                        acknowledgement.client_instance_id,
                        acknowledgement.sequence,
                        acknowledgement.request_fingerprint,
                        acknowledgement.response_json,
                        acknowledgement.expires_at_ms,
                    ],
                )?;
                tx.execute(
                    "UPDATE job_leases
                        SET expires_at_ms = CASE
                              WHEN expires_at_ms < ?1 THEN expires_at_ms ELSE ?1 END,
                            revision = revision + 1, updated_at_ms = ?1
                      WHERE resource = ?2 AND owner_node_id = ?3 AND fence = ?4
                        AND revision < 9223372036854775807
                        AND expires_at_ms > ?1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = ?5 AND session_id = ?6
                            AND owner_node_id = ?3 AND owner_epoch = ?4
                            AND state = 'ended' AND updated_at_ms = ?1)",
                    params![
                        acknowledgement.updated_at_ms,
                        lease_resource,
                        acknowledgement.owner_node_id,
                        acknowledgement.owner_epoch,
                        acknowledgement.incarnation_id,
                        acknowledgement.session_id,
                    ],
                )?;
                tx.execute(
                    &format!("DELETE FROM media_playback_pointers
                      WHERE current_incarnation_id = ?1
                        AND EXISTS (SELECT 1 FROM media_sessions ended_session
                          WHERE ended_session.incarnation_id = ?1 AND ended_session.session_id = ?2
                            AND ended_session.owner_node_id = ?3 AND ended_session.owner_epoch = ?4
                            AND ended_session.state = 'ended' AND ended_session.updated_at_ms = ?5
                            AND ended_session.{owner_column} = media_playback_pointers.{owner_column}
                            AND ended_session.playback_id = media_playback_pointers.playback_id)"),
                    params![
                        acknowledgement.incarnation_id,
                        acknowledgement.session_id,
                        acknowledgement.owner_node_id,
                        acknowledgement.owner_epoch,
                        acknowledgement.updated_at_ms,
                    ],
                )?;
                tx.execute(
                    "DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = ?1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = ?1 AND session_id = ?2
                            AND owner_node_id = ?3 AND owner_epoch = ?4
                            AND state = 'ended' AND updated_at_ms = ?5)",
                    params![
                        acknowledgement.incarnation_id,
                        acknowledgement.session_id,
                        acknowledgement.owner_node_id,
                        acknowledgement.owner_epoch,
                        acknowledgement.updated_at_ms,
                    ],
                )?;
            }
            tx.commit()?;
            Ok(exact)
        })
        .await
    }

    async fn media_session_terminal_ack(
        &self,
        session_id: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionTerminalAck>, StoreError> {
        if !valid_uuid(session_id) || now_ms <= 0 {
            return Ok(None);
        }
        let session_id = session_id.to_owned();
        self.with_read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                            client_instance_id, sequence, request_fingerprint, response_json,
                            expires_at_ms, updated_at_ms
                       FROM media_session_terminal_acks
                      WHERE session_id = ?1 AND expires_at_ms > ?2",
                    params![session_id, now_ms],
                    terminal_ack_from_row,
                )
                .optional()?)
        })
        .await
    }

    // A starting request with a BLOCKED route still belongs to activation,
    // even when its admission claim outlives the initial media lease. Otherwise
    // inventory can admit it just before confirmation shortens that claim,
    // and renewal interprets the resulting rejection as ownership loss.
    // Confirmed finite handoffs must remain renewable while projection settles.
    async fn renew_media_sessions(
        &self,
        owner_node_id: &str,
        renewals: &[MediaSessionRenewal],
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Vec<String>, StoreError> {
        renew_with_authority(
            self,
            owner_node_id,
            renewals,
            now_ms,
            lease_expires_at_ms,
            None,
        )
        .await
    }
    async fn renew_source_media_session(
        &self,
        authority: &crate::sharing_source_sessions::SourceOwnedRouteAuthority,
        renewal: &MediaSessionRenewal,
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        let renewed = renew_with_authority(
            self,
            &authority.assignment.owner_node_id,
            std::slice::from_ref(renewal),
            now_ms,
            lease_expires_at_ms,
            Some(authority),
        )
        .await?;
        if renewed.is_empty() {
            return Ok(None);
        }
        Ok(self
            .media_session_route_by_incarnation(&renewal.incarnation_id)
            .await?
            .filter(|route| {
                route.principal == authority.assignment.binding.principal
                    && route.session_id == authority.session_id
                    && route.owner_node_id == authority.assignment.owner_node_id
                    && route.owner_epoch == renewal.owner_epoch
                    && route.state == "active"
                    && route.lease_expires_at_ms == lease_expires_at_ms
            }))
    }

    async fn expired_media_sessions(
        &self,
        now_ms: i64,
        after: Option<MediaSessionTakeoverCursor>,
        limit: usize,
    ) -> Result<crate::domain::TakeoverInventory, StoreError> {
        if now_ms < 0 {
            return Err(StoreError::Task(
                "invalid media-session takeover inventory time".to_owned(),
            ));
        }
        let limit = i64::try_from(limit.min(MAX_TAKEOVER_CANDIDATES)).unwrap_or(0);
        let (has_cursor, after_lease_expires_at_ms, after_incarnation_id) = match after {
            Some(after) => {
                if after.lease_expires_at_ms < 0 || after.incarnation_id.is_empty() {
                    return Err(StoreError::Task(
                        "invalid media-session takeover inventory cursor".to_owned(),
                    ));
                }
                (1_i64, after.lease_expires_at_ms, after.incarnation_id)
            }
            None => (0_i64, 0_i64, String::new()),
        };
        self.note_settings_read(&[
            crate::store::keys::CLUSTER_MEDIA_POOL_ENABLED,
            crate::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
        ]);
        self.with_read(move |conn| {
            let route_cols = route_projection(conn)?;
            let owner_column = if route_cols == PRINCIPAL_ROUTE_COLS {
                "owner_key"
            } else {
                "user_id"
            };
            // The switch pair is read by the statement that lists the page,
            // as on the replicated twin, which says why.
            let mut statement = conn.prepare(&format!(
                "SELECT page.*, gate.takeover_enabled FROM
                  (SELECT EXISTS (SELECT 1 FROM settings WHERE key = ?7 AND value = '1')
                      AND EXISTS (SELECT 1 FROM settings WHERE key = ?8 AND value = '1')
                      AS takeover_enabled) gate
                  LEFT JOIN (SELECT {route_cols} FROM media_sessions
                  WHERE state = 'active' AND lease_expires_at_ms <= ?1
                    AND publication_ready_at_ms != ?6
                    -- A draining predecessor is not work to inherit. Its
                    -- successor is already the pointer's current incarnation
                    -- and is being served by whoever owns it; adopting the
                    -- predecessor would put a second node behind a stream the
                    -- client has been told to leave. The sweep ends it
                    -- instead. Durable rather than inferred from the pointer,
                    -- which is exactly the case a dead owner cannot rely on.
                    AND drain_deadline_ms IS NULL
                    AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE request.{owner_column} = media_sessions.{owner_column}
                        AND request.incarnation_id = media_sessions.incarnation_id
                        AND request.state = 'starting'
                        AND request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)
                    AND (?2 = 0 OR lease_expires_at_ms > ?3
                      OR (lease_expires_at_ms = ?3 AND incarnation_id > ?4))
                  ORDER BY lease_expires_at_ms, incarnation_id LIMIT ?5) page
                  ON gate.takeover_enabled
                  ORDER BY page.lease_expires_at_ms, page.incarnation_id",
                route_cols = route_cols
            ))?;
            // The gate is the last column; route_from_row reads the page's.
            let gate = statement.column_count() - 1;
            let rows = statement
                .query_map(
                    params![
                        now_ms,
                        has_cursor,
                        after_lease_expires_at_ms,
                        after_incarnation_id,
                        limit,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                        crate::store::keys::CLUSTER_MEDIA_POOL_ENABLED,
                        crate::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
                    ],
                    |row| {
                        let enabled = row.get::<_, i64>(gate)? != 0;
                        let route = match row.get::<_, Option<String>>(0)? {
                            Some(_) => Some(route_from_row(row)?),
                            None => None,
                        };
                        Ok((enabled, route))
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;
            let enabled = rows.first().is_some_and(|(enabled, _)| *enabled);
            Ok(if enabled {
                crate::domain::TakeoverInventory::Expired(
                    rows.into_iter().filter_map(|(_, route)| route).collect(),
                )
            } else {
                crate::domain::TakeoverInventory::Disabled
            })
        })
        .await
    }

    async fn claim_media_session_takeover(
        &self,
        takeover: &MediaSessionTakeover,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_takeover(takeover)?;
        let takeover = takeover.clone();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_column = if rebuilt { "owner_key" } else { "user_id" };
            let live_session = live_local_session_predicate(rebuilt, "media_sessions");
            let live_alias = live_local_session_predicate(rebuilt, "session");
            let lease_resource = format!("session:{}", takeover.incarnation_id);
            let removed_owner_key = removed_job_owner_key(&takeover.next_owner_node_id);
            let route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions session
                          WHERE incarnation_id = ?1 AND owner_node_id = ?2
                            AND owner_epoch = ?3 AND state = 'active' AND {live_alias}
                            AND lease_expires_at_ms <= ?4
                            AND publication_ready_at_ms != ?6
                            -- Never adopt a draining predecessor; the sweep
                            -- ends it. The CAS carries this as well as the
                            -- inventory above because the inventory is a read
                            -- and the drain can begin between the two.
                            AND drain_deadline_ms IS NULL
                            AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                              WHERE request.{owner_column} = session.{owner_column}
                                AND request.incarnation_id = session.incarnation_id
                                AND request.state = 'starting'
                                AND session.publication_ready_at_ms = 0
                                AND request.claim_expires_at_ms <= session.lease_expires_at_ms)
                            AND EXISTS (SELECT 1 FROM job_leases lease
                              WHERE lease.resource = ?5
                                AND lease.owner_node_id = session.owner_node_id
                                AND lease.fence = session.owner_epoch
                                AND lease.expires_at_ms = session.lease_expires_at_ms
                                AND lease.expires_at_ms <= ?4
                                AND lease.fence < 9223372036854775807
                                AND lease.revision < 9223372036854775807)",
                        route_cols = route_projection(conn)?
                    ),
                    params![
                        takeover.incarnation_id,
                        takeover.expected_owner_node_id,
                        takeover.expected_owner_epoch,
                        takeover.now_ms,
                        lease_resource,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                    ],
                    route_from_row,
                )
                .optional()?;
            let Some(mut route) = route else {
                tx.commit()?;
                return Ok(None);
            };
            let next_epoch = takeover.expected_owner_epoch.saturating_add(1);
            if tx.execute(
                &format!(
                    "UPDATE job_leases
                    SET owner_node_id = ?1, fence = ?2, revision = revision + 1,
                        expires_at_ms = ?3, updated_at_ms = ?4
                  WHERE resource = ?5 AND owner_node_id = ?6 AND fence = ?7
                    AND expires_at_ms = ?8 AND expires_at_ms <= ?4
                    AND fence < 9223372036854775807
                    AND revision < 9223372036854775807
                    AND NOT EXISTS (SELECT 1 FROM settings WHERE key = ?9)
                    AND EXISTS (SELECT 1 FROM media_sessions session
                      WHERE ('session:' || session.incarnation_id) = ?5
                        AND session.owner_node_id = ?6 AND session.owner_epoch = ?7
                        AND {live_alias})"
                ),
                params![
                    takeover.next_owner_node_id,
                    next_epoch,
                    takeover.lease_expires_at_ms,
                    takeover.now_ms,
                    lease_resource,
                    takeover.expected_owner_node_id,
                    takeover.expected_owner_epoch,
                    route.lease_expires_at_ms,
                    removed_owner_key,
                ],
            )? != 1
            {
                tx.rollback()?;
                return Ok(None);
            }
            if tx.execute(
                &format!(
                    "UPDATE media_sessions
                    SET owner_node_id = ?1, owner_epoch = ?2,
                        lease_expires_at_ms = ?3,
                        discontinuity_sequence = discontinuity_sequence + 1,
                        updated_at_ms = ?4
                  WHERE incarnation_id = ?5 AND owner_node_id = ?6 AND owner_epoch = ?7
                    AND state = 'active' AND {live_session} AND lease_expires_at_ms = ?8
                    AND lease_expires_at_ms <= ?4
                    AND publication_ready_at_ms != ?10
                    AND drain_deadline_ms IS NULL
                    AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE request.{owner_column} = media_sessions.{owner_column}
                        AND request.incarnation_id = media_sessions.incarnation_id
                        AND request.state = 'starting'
                        AND media_sessions.publication_ready_at_ms = 0
                        AND request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)
                    AND discontinuity_sequence < 9223372036854775807
                    AND EXISTS (SELECT 1 FROM job_leases
                      WHERE resource = ?9 AND owner_node_id = ?1 AND fence = ?2
                        AND expires_at_ms = ?3 AND updated_at_ms = ?4)"
                ),
                params![
                    takeover.next_owner_node_id,
                    next_epoch,
                    takeover.lease_expires_at_ms,
                    takeover.now_ms,
                    takeover.incarnation_id,
                    takeover.expected_owner_node_id,
                    takeover.expected_owner_epoch,
                    route.lease_expires_at_ms,
                    lease_resource,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                ],
            )? != 1
            {
                tx.rollback()?;
                return Ok(None);
            }
            let request_owner = local_owner_predicate(rebuilt, 1);
            let request_update_owner = local_owner_predicate(rebuilt, 3);
            let starting_requests: i64 = tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM media_session_requests
                  WHERE {request_owner} AND incarnation_id = ?2
                    AND request_fingerprint = ?3 AND playback_id = ?4
                    AND state = 'starting'"
                ),
                params![
                    crate::store::local_media_principal_id(&route.principal)?,
                    takeover.incarnation_id,
                    route.request_fingerprint,
                    route.playback_id,
                ],
                |row| row.get(0),
            )?;
            if starting_requests > 1
                || (starting_requests == 1
                    && tx.execute(
                        &format!(
                            "UPDATE media_session_requests
                            SET owner_node_id = ?1, updated_at_ms = ?2
                          WHERE {request_update_owner} AND incarnation_id = ?4
                            AND request_fingerprint = ?5 AND playback_id = ?6
                            AND owner_node_id = ?7 AND state = 'starting'"
                        ),
                        params![
                            takeover.next_owner_node_id,
                            takeover.now_ms,
                            crate::store::local_media_principal_id(&route.principal)?,
                            takeover.incarnation_id,
                            route.request_fingerprint,
                            route.playback_id,
                            takeover.expected_owner_node_id,
                        ],
                    )? != 1)
            {
                tx.rollback()?;
                return Ok(None);
            }
            tx.execute(
                &format!(
                    "DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session' AND consumer_id = ?1
                    AND consumer_epoch = ?2
                    AND EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = ?1 AND owner_node_id = ?3
                        AND owner_epoch = ?4 AND state = 'active' AND {live_session})"
                ),
                params![
                    takeover.incarnation_id,
                    takeover.expected_owner_epoch,
                    takeover.next_owner_node_id,
                    next_epoch,
                ],
            )?;
            route.owner_node_id = takeover.next_owner_node_id;
            route.owner_epoch = next_epoch;
            route.lease_expires_at_ms = takeover.lease_expires_at_ms;
            route.discontinuity_sequence = route.discontinuity_sequence.saturating_add(1);
            route.updated_at_ms = takeover.now_ms;
            tx.commit()?;
            Ok(Some(route))
        })
        .await
    }

    async fn end_media_session_if_owner(
        &self,
        end: &MediaSessionEnd,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(&end.incarnation_id)
            || !valid_uuid(&end.session_id)
            || end.expected_owner_node_id.is_empty()
            || end.expected_owner_node_id.len() > 256
            || end.expected_owner_epoch <= 0
            || end.expected_lease_expires_at_ms <= 0
            || !crate::domain::valid_media_session_terminal_reason(&end.terminal_reason)
            || end.now_ms < 0
        {
            return Err(StoreError::Task(
                "invalid exact media-session end".to_owned(),
            ));
        }
        let end = end.clone();
        let native_source = self.source_authority.get().cloned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_expression = if rebuilt { "owner_key" } else { "('local:' || user_id)" };
            let mut route = tx
                .query_row(
                    &format!("SELECT {route_cols} FROM media_sessions
                          WHERE incarnation_id = ?1 AND session_id = ?2
                            AND owner_node_id = ?3 AND owner_epoch = ?4", route_cols = route_projection(conn)?),
                    params![
                        end.incarnation_id,
                        end.session_id,
                        end.expected_owner_node_id,
                        end.expected_owner_epoch,
                    ],
                    route_from_row,
                )
                .optional()?;
            let Some(current_route) = route.as_mut() else {
                tx.commit()?;
                return Ok(None);
            };
            if let (Some(authority), PlaybackPrincipal::Sharing { .. }) =
                (&native_source, &current_route.principal)
            {
                let guard = authority.literal_predicate();
                let current: bool = tx.query_row(&format!("SELECT {guard}"), [], |row| row.get(0))?;
                if !current {
                    return Ok(None);
                }
            }
            if current_route.state != "ended" {
                let changed = tx.execute(
                    "UPDATE media_sessions SET state = 'ended', terminal_reason = ?2, lease_expires_at_ms = ?1,
                            publication_ready_at_ms = ?7, updated_at_ms = ?1
                      WHERE incarnation_id = ?3 AND session_id = ?4
                        AND owner_node_id = ?5 AND owner_epoch = ?6
                        AND lease_expires_at_ms = ?8 AND state = 'active'",
                    params![
                        end.now_ms,
                        end.terminal_reason,
                        end.incarnation_id,
                        end.session_id,
                        end.expected_owner_node_id,
                        end.expected_owner_epoch,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                        end.expected_lease_expires_at_ms,
                    ],
                )?;
                if changed != 1 {
                    tx.commit()?;
                    return Ok(None);
                }
                current_route.state = "ended".to_owned();
                current_route.terminal_reason = Some(end.terminal_reason.clone());
                current_route.lease_expires_at_ms = end.now_ms;
                current_route.publication_ready_at_ms = MEDIA_SESSION_PUBLICATION_BLOCKED;
                current_route.updated_at_ms = end.now_ms;
            }
            let lease_resource = format!("session:{}", end.incarnation_id);
            tx.execute(
                "UPDATE job_leases
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < ?1 THEN expires_at_ms ELSE ?1 END,
                        revision = revision + 1, updated_at_ms = ?1
                  WHERE resource = ?2 AND owner_node_id = ?3 AND fence = ?4
                    AND revision < 9223372036854775807",
                params![
                    end.now_ms,
                    lease_resource,
                    end.expected_owner_node_id,
                    end.expected_owner_epoch,
                ],
            )?;
            tx.execute(
                &format!("DELETE FROM media_playback_pointers
                  WHERE {owner_expression} = ?1 AND playback_id = ?2 AND current_incarnation_id = ?3"),
                params![
                    current_route.principal.owner_key(),
                    current_route.playback_id,
                    end.incarnation_id
                ],
            )?;
            tx.execute(
                "DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session' AND consumer_id = ?1
                    AND consumer_epoch = ?2",
                params![end.incarnation_id, end.expected_owner_epoch],
            )?;
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn end_media_session(
        &self,
        session_id: &str,
        terminal_reason: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(session_id) {
            return Ok(None);
        }
        if !crate::domain::valid_media_session_terminal_reason(terminal_reason) {
            return Err(StoreError::Task(
                "invalid media-session terminal reason".to_owned(),
            ));
        }
        let session_id = session_id.to_owned();
        let terminal_reason = terminal_reason.to_owned();
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let owner_expression = if rebuilt { "owner_key" } else { "('local:' || user_id)" };
            let mut route = tx
                .query_row(
                    &format!(
                        "SELECT {route_cols} FROM media_sessions WHERE session_id = ?1",
                        route_cols = route_projection(conn)?
                    ),
                    [session_id.as_str()],
                    route_from_row,
                )
                .optional()?;
            if let Some(route) = route.as_mut() {
                let lease_resource = format!("session:{}", route.incarnation_id);
                tx.execute(
                    "UPDATE media_sessions SET state = 'ended', terminal_reason = ?2,
                            lease_expires_at_ms = ?1, publication_ready_at_ms = ?4,
                            updated_at_ms = ?1
                      WHERE incarnation_id = ?3 AND state != 'ended'",
                    params![
                        now_ms,
                        terminal_reason,
                        route.incarnation_id,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                    ],
                )?;
                if route.state != "ended" {
                    route.state = "ended".to_owned();
                    route.terminal_reason = Some(terminal_reason.clone());
                    route.lease_expires_at_ms = now_ms;
                    route.publication_ready_at_ms = MEDIA_SESSION_PUBLICATION_BLOCKED;
                    route.updated_at_ms = now_ms;
                }
                tx.execute(
                    "UPDATE job_leases
                        SET expires_at_ms = CASE
                              WHEN expires_at_ms < ?1 THEN expires_at_ms ELSE ?1 END,
                            revision = revision + 1, updated_at_ms = ?1
                      WHERE resource = ?2 AND owner_node_id = ?3 AND fence = ?4
                        AND revision < 9223372036854775807
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = ?5 AND state = 'ended')",
                    params![
                        now_ms,
                        lease_resource,
                        route.owner_node_id,
                        route.owner_epoch,
                        route.incarnation_id,
                    ],
                )?;
                tx.execute(
                    &format!("DELETE FROM media_playback_pointers
                      WHERE {owner_expression} = ?1 AND playback_id = ?2 AND current_incarnation_id = ?3"),
                    params![
                        route.principal.owner_key(),
                        route.playback_id,
                        route.incarnation_id
                    ],
                )?;
                tx.execute(
                    // Every epoch's pin, matching the replicated backend: the
                    // incarnation is over, so no generation of it may keep a
                    // shared-cache root alive. `consumer_id` is the
                    // incarnation, which §7.1 forbids reusing, so this can
                    // never reach a different live session's pin.
                    "DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = ?1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = ?1 AND state = 'ended')",
                    params![route.incarnation_id],
                )?;
            }
            tx.commit()?;
            Ok(route)
        })
        .await
    }

    async fn maintain_media_sessions(&self, now_ms: i64) -> Result<(), StoreError> {
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let owner_column = if route_projection(&tx)? == PRINCIPAL_ROUTE_COLS {
                "owner_key"
            } else {
                "user_id"
            };
            let failed_cutoff = now_ms.saturating_sub(FAILED_RETENTION_MS);
            let adaptive: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='media_resource_requests')", [], |row| row.get(0))?;
            let adaptive_layout = if owner_column == "owner_key" { attempt_schema::Layout::Principal } else { attempt_schema::Layout::Legacy };
            let any_adaptive: bool = tx.query_row(&format!("SELECT NOT({})",attempt_schema::absent_guard()),[],|row|row.get(0))?;
            if any_adaptive && (!adaptive || !attempt_schema::sqlite_ready(&tx,adaptive_layout)?) {
                return Err(StoreError::Migration("adaptive maintenance authority unavailable".into()));
            }
            let ordinary_request = attempt_schema::ordinary_request_filter(adaptive_layout,"media_session_requests",adaptive);
            let ordinary_request_alias = attempt_schema::ordinary_request_filter(adaptive_layout,"request",adaptive);
            let ordinary_route = attempt_schema::ordinary_route_filter("media_sessions",adaptive);
            let ordinary_route_alias = attempt_schema::ordinary_route_filter("session",adaptive);
            let source_layout = adaptive_layout == attempt_schema::Layout::Principal;
            let unheld_request = crate::store::sharing_source_sessions::unheld_filter("media_session_requests", source_layout);
            let unheld_request_alias = crate::store::sharing_source_sessions::unheld_filter("request", source_layout);
            let unheld_route = crate::store::sharing_source_sessions::unheld_filter("media_sessions", source_layout);
            let ordinary_lease = attempt_schema::ordinary_lease_filter("lease",adaptive);
            let retained_cutoff = now_ms.saturating_sub(RESOLVED_RETENTION_MS);
            let retire_before = now_ms.saturating_sub(TAKEOVER_RECOVERY_MS);
            // Compiling a media_sessions UPDATE expands its trigger graph even
            // when no row qualifies. Claims run this cleanup before admission;
            // concurrent cold starts must not spend their budget compiling
            // three no-op updates. Check their candidates in this same
            // transaction, preserving the cleanup order and original writes.

            // A preparation expires on **its own deadline**, and this is the
            // durable thing that enforces it. (It said "the only thing" until
            // 2026-09-08; `arm_preparation_deadline` in `http/hls.rs` also
            // fires, in-process, and its job is the actor's in-memory slot,
            // which nothing here settles. Neither is the only enforcement and
            // both are needed.)
            //
            // A staged row sits at the publication sentinel — deliberately, so
            // takeover inventory never mistakes a successor nobody waited for
            // for a serving route. But `owned_media_sessions` and
            // `expired_media_sessions` both exclude that sentinel, so a staged
            // successor is invisible to the lease loop *and* to the retirement
            // sweep below. Nothing renews it and nothing reaps it: it would
            // simply wait for the generic retirement to notice its lease, which
            // is `now - TAKEOVER_RECOVERY_MS` on a five-minute tick — minutes
            // after the deadline the operator was promised, holding the
            // playback's one-preparation slot and one of the user's active rows
            // the whole time.
            //
            // Keyed on the ledger's `deadline_ms` rather than on the lease,
            // because that column *is* the contract: the owner wrote it, the
            // owner cannot renew past it, and a successor still wanted at that
            // moment has been committed already — commit deletes this row.
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM media_session_preparations WHERE deadline_ms <= ?1)",
                params![now_ms], |row| row.get::<_, bool>(0),
            )? {
            tx.execute(
                &format!("UPDATE media_sessions SET state = 'ended', terminal_reason = 'replaced', lease_expires_at_ms = ?1,
                        publication_ready_at_ms = ?3, updated_at_ms = ?1
                  WHERE incarnation_id IN (
                    SELECT staged.staged_incarnation_id FROM media_session_preparations staged
                     JOIN media_sessions staged_session
                       ON staged_session.incarnation_id = staged.staged_incarnation_id
                      AND staged_session.{owner_column} = staged.{owner_column}
                      AND staged_session.playback_id = staged.playback_id
                     WHERE staged.deadline_ms <= ?1
                     ORDER BY staged.deadline_ms, staged.staged_incarnation_id LIMIT ?2)"),
                params![now_ms, MAINTENANCE_BATCH, MEDIA_SESSION_PUBLICATION_BLOCKED],
            )?;
            }
            // The cross-node backstop for a drain. The owner ends its own
            // draining rows on the three-second tick it already runs, so this
            // is only reached when that node stopped running — and then
            // nothing else would end the row, because takeover refuses a
            // draining predecessor and the generic retirement below waits
            // `TAKEOVER_RECOVERY_MS` past a lease the dead owner is no longer
            // renewing. Five minutes is the backstop's interval, not the
            // drain's bound.
            //
            // `superseded` because that is what happened: the successor took
            // the pointer. The same cause the owner's own end writes, so a
            // client cannot tell which of the two got there first.
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM media_sessions
                      WHERE state = 'active' AND drain_deadline_ms IS NOT NULL
                        AND drain_deadline_ms <= ?1)",
                params![now_ms],
                |row| row.get::<_, bool>(0),
            )? {
                tx.execute(
                    "UPDATE media_sessions SET state = 'ended', terminal_reason = 'superseded',
                            lease_expires_at_ms = ?1, publication_ready_at_ms = ?3,
                            updated_at_ms = ?1
                      WHERE incarnation_id IN (
                        SELECT incarnation_id FROM media_sessions
                         WHERE state = 'active' AND drain_deadline_ms IS NOT NULL
                           AND drain_deadline_ms <= ?1
                         ORDER BY drain_deadline_ms, incarnation_id LIMIT ?2)",
                    params![now_ms, MAINTENANCE_BATCH, MEDIA_SESSION_PUBLICATION_BLOCKED],
                )?;
            }
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM media_sessions
                      WHERE state = 'active' AND lease_expires_at_ms <= ?1)",
                params![retire_before],
                |row| row.get::<_, bool>(0),
            )? {
                tx.execute(
                    "UPDATE media_sessions SET state = 'ended', terminal_reason = 'replaced', lease_expires_at_ms = ?1,
                            publication_ready_at_ms = ?4, updated_at_ms = ?1
                      WHERE incarnation_id IN (
                        SELECT incarnation_id FROM media_sessions
                         WHERE state = 'active' AND lease_expires_at_ms <= ?3
                         ORDER BY lease_expires_at_ms, incarnation_id LIMIT ?2)",
                    params![
                        now_ms,
                        MAINTENANCE_BATCH,
                        retire_before,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                    ],
                )?;
            }
            tx.execute(
                "DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session'
                    AND consumer_id IN (
                      SELECT incarnation_id FROM media_sessions
                       WHERE state = 'ended' AND lease_expires_at_ms <= ?1
                       ORDER BY updated_at_ms, incarnation_id LIMIT ?2)",
                params![now_ms, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                "UPDATE job_leases
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < ?1 THEN expires_at_ms ELSE ?1 END,
                        revision = revision + 1, updated_at_ms = ?1
                  WHERE revision < 9223372036854775807 AND expires_at_ms > ?1
                    AND resource IN (
                      SELECT 'session:' || session.incarnation_id
                        FROM media_sessions session
                        JOIN job_leases lease
                          ON lease.resource = 'session:' || session.incarnation_id
                       WHERE session.state = 'ended'
                         AND session.lease_expires_at_ms <= ?1
                         AND lease.expires_at_ms > ?1
                       ORDER BY session.updated_at_ms, session.incarnation_id LIMIT ?2)",
                params![now_ms, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM media_playback_pointers WHERE rowid IN (
                   SELECT pointer.rowid FROM media_playback_pointers pointer
                   LEFT JOIN media_sessions session
                     ON session.incarnation_id = pointer.current_incarnation_id
                    AND session.{owner_column} = pointer.{owner_column}
                    AND session.playback_id = pointer.playback_id
                  WHERE session.incarnation_id IS NULL OR session.state != 'active'
                     OR session.lease_expires_at_ms <= ?2
                  ORDER BY pointer.updated_at_ms, pointer.rowid LIMIT ?1)"),
                params![MAINTENANCE_BATCH, retire_before],
            )?;
            // The ledger's own reaper, and the reason the preparation deadline
            // can be a single clock. The retirement above already ended any
            // staged row whose deadline passed — a staged row is `active`, so
            // it is in that sweep like any other — and this clears the ledger
            // entry it left behind. Without it a dead owner's preparation
            // would hold the one-per-playback slot forever and refuse every
            // future prepare for that player.
            //
            // Keyed on the successor's state, never on the deadline, so it can
            // never race a live preparation whose owner is still renewing.
            tx.execute(
                &format!("DELETE FROM media_session_preparations WHERE rowid IN (
                   SELECT preparation.rowid FROM media_session_preparations preparation
                   LEFT JOIN media_sessions session
                     ON session.incarnation_id = preparation.staged_incarnation_id
                    AND session.{owner_column} = preparation.{owner_column}
                    AND session.playback_id = preparation.playback_id
                  WHERE session.incarnation_id IS NULL OR session.state != 'active'
                  ORDER BY preparation.updated_at_ms, preparation.rowid LIMIT ?1)"),
                params![MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT rowid FROM media_session_requests
                    WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'starting' AND claim_expires_at_ms <= ?1
                    ORDER BY claim_expires_at_ms, rowid LIMIT ?2)"),
                params![now_ms, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT rowid FROM media_session_requests
                    WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'failed' AND updated_at_ms < ?1
                    ORDER BY updated_at_ms, rowid LIMIT ?2)"),
                params![failed_cutoff, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT request.rowid FROM media_session_requests request
                    WHERE {ordinary_request_alias} AND {unheld_request_alias} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=request.incarnation_id) AND request.state = 'resolved' AND request.updated_at_ms < ?1
                      AND NOT EXISTS (SELECT 1 FROM media_sessions session
                        WHERE session.incarnation_id = request.incarnation_id
                          AND session.{owner_column} = request.{owner_column}
                          AND session.playback_id = request.playback_id
                          AND session.state = 'active' AND session.lease_expires_at_ms > ?2)
                    ORDER BY request.updated_at_ms, request.rowid LIMIT ?3)"),
                params![retained_cutoff, now_ms, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM job_leases WHERE rowid IN (
                   SELECT lease.rowid FROM job_leases lease
                   JOIN media_sessions session
                     ON lease.resource = 'session:' || session.incarnation_id
                    WHERE {ordinary_route_alias} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=session.incarnation_id) AND session.state = 'ended' AND session.updated_at_ms < ?1
                    ORDER BY session.updated_at_ms, lease.rowid LIMIT ?2)"),
                params![retained_cutoff, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                "DELETE FROM media_session_terminal_acks WHERE rowid IN (
                   SELECT acknowledgement.rowid FROM media_session_terminal_acks acknowledgement
                    WHERE acknowledgement.expires_at_ms <= ?1
                       OR NOT EXISTS (SELECT 1 FROM media_sessions session
                            WHERE session.session_id = acknowledgement.session_id
                              AND session.incarnation_id = acknowledgement.incarnation_id)
                    ORDER BY acknowledgement.expires_at_ms, acknowledgement.rowid LIMIT ?2)",
                params![now_ms, MAINTENANCE_BATCH],
            )?;
            tx.execute("DELETE FROM continuous_quality_ledgers WHERE generation IN (
                SELECT ledger.generation FROM continuous_quality_ledgers ledger
                WHERE ledger.updated_at_ms < ?1 AND NOT EXISTS (SELECT 1 FROM media_sessions parent
                    WHERE parent.incarnation_id = ledger.generation AND parent.state = 'active')
                ORDER BY ledger.updated_at_ms, ledger.generation LIMIT ?2)",
                params![now_ms.saturating_sub(crate::playback::continuous_quality::QUALITY_RECEIPT_HORIZON_MS),MAINTENANCE_BATCH])?;
            tx.execute("DELETE FROM quality_preparation_owners WHERE staged_incarnation_id IN (
                SELECT owner.staged_incarnation_id FROM quality_preparation_owners owner
                WHERE NOT EXISTS (SELECT 1 FROM media_sessions child WHERE child.incarnation_id = owner.staged_incarnation_id)
                ORDER BY owner.staged_incarnation_id LIMIT ?1)", [MAINTENANCE_BATCH])?;
            tx.execute("DELETE FROM quality_cancellation_receipts WHERE receipt_key IN (
                SELECT receipt.receipt_key FROM quality_cancellation_receipts receipt
                WHERE receipt.updated_at_ms < ?1 AND NOT EXISTS (SELECT 1 FROM media_sessions session
                    WHERE session.incarnation_id = receipt.generation AND session.state = 'active')
                ORDER BY receipt.updated_at_ms, receipt.receipt_key LIMIT ?2)",
                params![now_ms.saturating_sub(60_000), MAINTENANCE_BATCH])?;
            tx.execute(
                &format!("DELETE FROM media_sessions WHERE rowid IN (
                   SELECT rowid FROM media_sessions
                    WHERE {ordinary_route} AND {unheld_route} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_sessions.incarnation_id) AND state = 'ended' AND updated_at_ms < ?1
                    ORDER BY updated_at_ms, rowid LIMIT ?2)"),
                params![retained_cutoff, MAINTENANCE_BATCH],
            )?;
            tx.execute(
                &format!("DELETE FROM job_leases WHERE rowid IN (
                   SELECT lease.rowid FROM job_leases lease
                    WHERE {ordinary_lease} AND lease.resource LIKE 'session:%' AND lease.updated_at_ms < ?1
                      AND NOT EXISTS (SELECT 1 FROM media_sessions session
                        WHERE session.incarnation_id = CAST(substr(CAST(lease.resource AS BLOB), length(CAST('session:' AS BLOB)) + 1) AS TEXT)
                          AND lease.resource = 'session:' || session.incarnation_id)
                    ORDER BY lease.updated_at_ms, lease.rowid LIMIT ?2)"),
                params![retained_cutoff, MAINTENANCE_BATCH],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    async fn owned_media_sessions(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<Vec<OwnedMediaSessionLease>, StoreError> {
        if owner_node_id.is_empty() || owner_node_id.len() > 256 {
            return Err(StoreError::Task("invalid media-session owner".to_owned()));
        }
        let owner_node_id = owner_node_id.to_owned();
        self.with_read(move |conn| {
            let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
            let local_inventory = live_local_session_predicate(rebuilt, "media_sessions");
            let owner_column = if rebuilt { "owner_key" } else { "user_id" };
            let principal_columns = if rebuilt {
                "owner_key, principal_kind, share_grant_id, share_viewer_key"
            } else {
                "('local:' || user_id), 'local', NULL, NULL"
            };
            let mut statement = conn.prepare(&format!(
                "SELECT incarnation_id, session_id, owner_epoch, lease_expires_at_ms,
                        drain_deadline_ms, user_id, {principal_columns}
                   FROM media_sessions
                  WHERE owner_node_id = ?1 AND state = 'active' AND ({local_inventory})
                    AND lease_expires_at_ms > ?2
                    AND (publication_ready_at_ms != ?4 OR EXISTS (
                      SELECT 1 FROM media_playback_pointers pointer
                       WHERE pointer.{owner_column} = media_sessions.{owner_column}
                         AND pointer.playback_id = media_sessions.playback_id
                         AND pointer.current_incarnation_id = media_sessions.incarnation_id))
                    AND NOT EXISTS (SELECT 1 FROM media_session_preparations staged
                      WHERE staged.staged_incarnation_id = media_sessions.incarnation_id)
                    AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE request.{owner_column} = media_sessions.{owner_column}
                        AND request.incarnation_id = media_sessions.incarnation_id
                        AND request.state = 'starting'
                        AND (media_sessions.publication_ready_at_ms = ?4
                          OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms))
                  ORDER BY updated_at_ms, incarnation_id LIMIT ?3",
            ))?;
            let leases = statement
                .query_map(
                    params![
                        owner_node_id,
                        now_ms,
                        MAX_OWNED,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                    ],
                    |row| {
                        Ok(OwnedMediaSessionLease {
                            principal: projected_principal(row, 5, 6)?,
                            incarnation_id: row.get(0)?,
                            session_id: row.get(1)?,
                            owner_epoch: row.get(2)?,
                            lease_expires_at_ms: row.get(3)?,
                            drain_deadline_ms: row.get(4)?,
                        })
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(leases)
        })
        .await
    }

    async fn owned_media_sessions_hint(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if owner_node_id.is_empty() || owner_node_id.len() > 256 {
            return Err(StoreError::Task("invalid media-session owner".to_owned()));
        }
        let owner_node_id = owner_node_id.to_owned();
        self.with_read(move |conn| {
            let owned: i64 = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM media_sessions \
                 WHERE owner_node_id = ?1 AND state = 'active' \
                   AND lease_expires_at_ms > ?2)",
                params![owner_node_id, now_ms],
                |row| row.get(0),
            )?;
            Ok(owned != 0)
        })
        .await
    }

    async fn reserve_producer_recovery(
        &self,
        request: &crate::domain::ProducerRecoveryRequest,
        now_ms: i64,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
        let request = crate::store::validated_recovery_request(request)?;
        let restriction = crate::store::encoded_recovery_restriction(&request)?;
        // Checked once, here, so the insert cannot silently wrap a later
        // attempt behind an earlier one.
        let failed_producer_attempt =
            crate::store::checked_recovery_counter(request.failed_producer_attempt)?;
        let decision_sequence = crate::store::checked_recovery_counter(request.decision_sequence)?;
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            let user_id = crate::store::local_media_principal_id(&request.principal)?;
            if rebuilt
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM users WHERE id=?1)",
                    [user_id],
                    |row| row.get::<_, bool>(0),
                )?
            {
                return Ok(None);
            }
            let (owner_columns, owner_values, conflict) = if rebuilt {
                (
                    "owner_key, principal_kind, share_grant_id, share_viewer_key,",
                    "('local:' || ?1), 'local', NULL, NULL,",
                    "owner_key, playback_id, recovery_epoch",
                )
            } else {
                ("", "", "user_id, playback_id, recovery_epoch")
            };
            // One conditional insert. A read followed by an insert is the race
            // that grants two nodes the same budget, and it looks correct in
            // every single-threaded test.
            //
            // `ON CONFLICT … DO NOTHING` rather than `INSERT OR IGNORE`:
            // IGNORE suppresses `CHECK`, `NOT NULL` and `UNIQUE` violations
            // too, so a row the schema rejected would read back as absent and
            // this method would report a spent budget for a write that never
            // happened. Only the primary-key collision is meant to be silent.
            tx.execute(
                &format!(
                    "INSERT INTO media_session_producer_recovery (
                     {owner_columns} user_id, playback_id, recovery_epoch, failed_incarnation_id,
                     failed_producer_attempt, decision_sequence, failed_plan_digest,
                     alternate_plan_digest, decode_restriction, state,
                     created_at_ms, updated_at_ms)
                 VALUES ({owner_values} ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'reserved', ?10, ?10)
                 ON CONFLICT ({conflict}) DO NOTHING"
                ),
                params![
                    crate::store::local_media_principal_id(&request.principal)?,
                    request.playback_id,
                    request.recovery_epoch,
                    request.failed_incarnation_id,
                    failed_producer_attempt,
                    decision_sequence,
                    request.failed_plan_digest,
                    request.alternate_plan_digest,
                    restriction,
                    now_ms,
                ],
            )?;
            // Read back rather than trusting the affected-row count: the row
            // that is there may be an *earlier* reservation for a different
            // failure, and the caller has to be told no rather than handed
            // somebody else's decision.
            let existing = read_recovery_row(
                &tx,
                &request.principal,
                &request.playback_id,
                &request.recovery_epoch,
            )?;
            tx.commit()?;
            let Some(existing) = existing else {
                return Ok(None);
            };
            // A settled row is a spent budget, not a grant. Returning it
            // because its failure identity happens to match would let an owner
            // that already installed an alternative — or already exhausted the
            // attempt — install a second one, which is the refund this ledger
            // exists to make impossible.
            if existing.state != crate::domain::ProducerRecoveryState::Reserved {
                return Ok(None);
            }
            // The restriction is part of the identity, not a payload. The
            // conditional insert does not update an existing row, so a request
            // whose restriction differs from the stored one would otherwise be
            // told yes and handed a restriction the store never accepted.
            if existing.failed_incarnation_id != request.failed_incarnation_id
                || existing.failed_producer_attempt != request.failed_producer_attempt
                || existing.decision_sequence != request.decision_sequence
                || existing.failed_plan_digest != request.failed_plan_digest
                || existing.alternate_plan_digest != request.alternate_plan_digest
                || existing.decode_restriction != request.decode_restriction
            {
                return Ok(None);
            }
            Ok(Some(existing))
        })
        .await
    }

    async fn settle_producer_recovery(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
        failed_incarnation_id: &str,
        state: crate::domain::ProducerRecoveryState,
        now_ms: i64,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        if matches!(state, crate::domain::ProducerRecoveryState::Reserved) {
            return Err(StoreError::Task(
                "a recovery cannot be settled back into reserved".to_owned(),
            ));
        }
        let (user_id, playback_id, recovery_epoch) =
            crate::store::validated_epoch_key(user_id, playback_id, recovery_epoch)?;
        let failed_incarnation_id = failed_incarnation_id.to_owned();
        if failed_incarnation_id.is_empty() || failed_incarnation_id.len() > 128 {
            return Err(StoreError::Task("failed_incarnation_id".to_owned()));
        }
        self.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let owner = local_owner_predicate(route_projection(&tx)? == PRINCIPAL_ROUTE_COLS, 3);
            tx.execute(
                // Numbered in text order to match the replicated twin exactly.
                // Hiqlite refuses a statement whose placeholders first appear
                // out of order, and the two spellings have to stay identical
                // or one backend enforces a contract the other does not.
                //
                // The incarnation predicate is the fence: without it, anything
                // that knows the three key fields can spend somebody else's
                // live reservation.
                &format!(
                    "UPDATE media_session_producer_recovery
                    SET state = ?1, updated_at_ms = ?2
                  WHERE {owner} AND playback_id = ?4 AND recovery_epoch = ?5
                    AND failed_incarnation_id = ?6
                    AND state = 'reserved'"
                ),
                params![
                    state.as_str(),
                    now_ms,
                    user_id,
                    playback_id,
                    recovery_epoch,
                    failed_incarnation_id
                ],
            )?;
            let settled = read_recovery_row(
                &tx,
                &crate::playback_principal::PlaybackPrincipal::LocalUser { user_id },
                &playback_id,
                &recovery_epoch,
            )?;
            tx.commit()?;
            Ok(settled.filter(|row| {
                row.state == state && row.failed_incarnation_id == failed_incarnation_id
            }))
        })
        .await
    }

    async fn producer_recovery_for_epoch(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
        if !principal.valid_admission_shape()
            || playback_id.is_empty()
            || playback_id.len() > 128
            || recovery_epoch.is_empty()
            || recovery_epoch.len() > 128
        {
            return Err(StoreError::Task(
                "invalid producer recovery identity".to_owned(),
            ));
        }
        let principal = principal.clone();
        let playback_id = playback_id.to_owned();
        let recovery_epoch = recovery_epoch.to_owned();
        self.with_conn(move |conn| {
            // A read, so no transaction: the connection mutex already
            // serializes this against every write in the store.
            read_recovery_row(conn, &principal, &playback_id, &recovery_epoch)
        })
        .await
    }

    async fn validation_corrupt_recovery_restriction(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        recovery_epoch: &str,
        stored: &str,
    ) -> Result<bool, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        let (playback_id, recovery_epoch, stored) = (
            playback_id.to_owned(),
            recovery_epoch.to_owned(),
            stored.to_owned(),
        );
        self.with_conn(move |conn| {
            let owner = local_owner_predicate(route_projection(conn)? == PRINCIPAL_ROUTE_COLS, 2);
            let changed = conn.execute(
                &format!(
                    "UPDATE media_session_producer_recovery
                    SET decode_restriction = ?1
                  WHERE {owner} AND playback_id = ?3 AND recovery_epoch = ?4"
                ),
                params![stored, user_id, playback_id, recovery_epoch],
            )?;
            Ok(changed > 0)
        })
        .await
    }
}

/// One ledger row, or nothing.
///
/// The row mapper validates the complete stored principal before returning
/// a ledger row. Payload validation happens afterwards through the converter
/// both backends share, so that a `decode_restriction` this build
/// cannot parse produces the *same* typed refusal here as it does on the
/// replicated store rather than a `rusqlite` conversion failure that reaches
/// the caller as a database error.
fn read_recovery_row(
    conn: &rusqlite::Connection,
    principal: &crate::playback_principal::PlaybackPrincipal,
    playback_id: &str,
    recovery_epoch: &str,
) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
    let rebuilt = route_projection(conn)? == PRINCIPAL_ROUTE_COLS;
    let (projection, owner, identity) = if rebuilt {
        (
            "owner_key, principal_kind, user_id, share_grant_id, share_viewer_key",
            "owner_key",
            rusqlite::types::Value::Text(principal.owner_key()),
        )
    } else {
        (
            "('local:' || user_id), 'local', user_id, NULL, NULL",
            "user_id",
            rusqlite::types::Value::Integer(crate::store::local_media_principal_id(principal)?),
        )
    };
    let row = conn
        .query_row(
            &format!(
                "SELECT failed_incarnation_id, failed_producer_attempt, decision_sequence,
                    failed_plan_digest, alternate_plan_digest, decode_restriction, state,
                    created_at_ms, updated_at_ms, {projection}
               FROM media_session_producer_recovery
              WHERE {owner} = ?1 AND playback_id = ?2 AND recovery_epoch = ?3"
            ),
            params![identity, playback_id, recovery_epoch],
            |row| {
                let owner_key: String = row.get(9)?;
                let kind: String = row.get(10)?;
                let grant: Option<String> = row.get(12)?;
                let viewer: Option<String> = row.get(13)?;
                let decoded = crate::playback_principal::PlaybackPrincipal::from_projection(
                    &kind,
                    row.get(11)?,
                    grant.as_deref(),
                    viewer.as_deref(),
                    &owner_key,
                )
                .map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        9,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    decoded,
                ))
            },
        )
        .optional()?;
    let Some((
        failed_incarnation_id,
        failed_producer_attempt,
        decision_sequence,
        failed_plan_digest,
        alternate_plan_digest,
        stored_restriction,
        state,
        created_at_ms,
        updated_at_ms,
        decoded,
    )) = row
    else {
        return Ok(None);
    };
    if decoded != *principal {
        return Ok(None);
    }
    crate::store::recovery_reservation_from_row(
        decoded,
        playback_id,
        recovery_epoch,
        failed_incarnation_id,
        failed_producer_attempt,
        decision_sequence,
        failed_plan_digest,
        alternate_plan_digest,
        stored_restriction,
        &state,
        created_at_ms,
        updated_at_ms,
    )
    .map(Some)
}

async fn renew_with_authority(
    store: &SqliteStore,
    owner_node_id: &str,
    renewals: &[MediaSessionRenewal],
    now_ms: i64,
    lease_expires_at_ms: i64,
    authority: Option<&crate::sharing_source_sessions::SourceOwnedRouteAuthority>,
) -> Result<Vec<String>, StoreError> {
    if owner_node_id.is_empty()
        || owner_node_id.len() > 256
        || renewals.len() > MAX_RENEWALS
        || renewals.iter().any(|renewal| !valid_renewal(renewal))
        || lease_expires_at_ms <= now_ms
    {
        return Err(StoreError::Task(
            "invalid media-session renewal batch".to_owned(),
        ));
    }
    let owner_node_id = owner_node_id.to_owned();
    let renewals = renewals.to_vec();
    let authority = authority.cloned();
    store.with_conn(move |conn| {
            let tx = conn.unchecked_transaction()?;
            let rebuilt = route_projection(&tx)? == PRINCIPAL_ROUTE_COLS;
            if let Some(authority)=authority.as_ref(){
                if renewals.len()!=1{return Ok(Vec::new())}
                let Some((sql,values))=crate::store::sharing_source_sessions::source_owned_renewal_guard(authority,&renewals[0],now_ms,lease_expires_at_ms)? else{return Ok(Vec::new())};
                let (sql,values)=crate::store::sharing::ordered(&sql,values)?;
                let values=values.into_iter().map(|v|match v{crate::store::sharing::Value::Integer(v)=>rusqlite::types::Value::Integer(v),crate::store::sharing::Value::Text(v)=>rusqlite::types::Value::Text(v)}).collect::<Vec<_>>();
                if let Err(error)=tx.execute(&sql,rusqlite::params_from_iter(values)){let error=StoreError::from(error);if crate::store::sharing_source_sessions::source_write_refused(&error){return Ok(Vec::new())}return Err(error)}
            }
            let owner_column = if rebuilt { "owner_key" } else { "user_id" };
            let live_session = if authority.is_some(){"1=1".to_owned()}else{live_local_session_predicate(rebuilt, "media_sessions")};
            let live_alias = if authority.is_some(){"1=1".to_owned()}else{live_local_session_predicate(rebuilt, "session")};
            let mut renewed = Vec::new();
            for renewal in renewals {
                let lease_resource = format!("session:{}", renewal.incarnation_id);
                let lease_renewed = tx.execute(
                    &format!("UPDATE job_leases SET expires_at_ms = ?1, revision = revision + 1,
                            updated_at_ms = ?2
                      WHERE resource = ?3 AND owner_node_id = ?4 AND fence = ?5
                        AND expires_at_ms > ?2 AND revision < 9223372036854775807
                        AND expires_at_ms = (SELECT lease_expires_at_ms FROM media_sessions
                          WHERE incarnation_id = ?6 AND owner_node_id = ?4 AND owner_epoch = ?5
                            AND state = 'active' AND {live_session} AND lease_expires_at_ms > ?2
                            AND (publication_ready_at_ms != ?7 OR EXISTS (
                              SELECT 1 FROM media_playback_pointers pointer
                               WHERE pointer.{owner_column} = media_sessions.{owner_column}
                                 AND pointer.playback_id = media_sessions.playback_id
                                 AND pointer.current_incarnation_id = media_sessions.incarnation_id))
                            -- A staged successor's deadline is its whole life,
                            -- and renewing it would be the one thing that can
                            -- make that deadline never arrive. The ledger's
                            -- reaper below says the retirement sweep ends a
                            -- staged row whose deadline passed like any other
                            -- active row — true only while nothing renews it.
                            -- The owner node holds a real VOD session for the
                            -- successor, so it is in `renewable_session_ids`
                            -- and would otherwise be pushed forward every tick
                            -- for as long as the node lives, holding an encoder
                            -- and an admission slot nobody will ever commit.
                            -- Keyed on the ledger row, which commit deletes, so
                            -- a committed successor renews normally from its
                            -- first tick after the commit.
                            AND NOT EXISTS (SELECT 1 FROM media_session_preparations staged
                              WHERE staged.staged_incarnation_id = media_sessions.incarnation_id
                                AND staged.{owner_column} = media_sessions.{owner_column}
                                AND staged.playback_id = media_sessions.playback_id)
                            AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                              WHERE request.{owner_column} = media_sessions.{owner_column}
                                AND request.incarnation_id = media_sessions.incarnation_id
                                AND request.state = 'starting'
                                AND (media_sessions.publication_ready_at_ms = ?7 OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)))"),
                    params![
                        lease_expires_at_ms,
                        now_ms,
                        lease_resource,
                        owner_node_id,
                        renewal.owner_epoch,
                        renewal.incarnation_id,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                    ],
                )? == 1;
                if lease_renewed
                    && tx.execute(
                        &format!("UPDATE media_sessions SET lease_expires_at_ms = ?1, updated_at_ms = ?2,
                              produced_playable_through_ms = MAX(
                                produced_playable_through_ms, ?7),
                              fetched_through_ms = MAX(fetched_through_ms, ?8),
                              media_sequence = MAX(media_sequence, ?9)
                      WHERE incarnation_id = ?3 AND owner_node_id = ?4 AND owner_epoch = ?5
                        AND state = 'active' AND {live_session} AND lease_expires_at_ms > ?2
                        AND (publication_ready_at_ms != ?10 OR EXISTS (
                          SELECT 1 FROM media_playback_pointers pointer
                           WHERE pointer.{owner_column} = media_sessions.{owner_column}
                             AND pointer.playback_id = media_sessions.playback_id
                             AND pointer.current_incarnation_id = media_sessions.incarnation_id))
                        AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting'
                            AND (media_sessions.publication_ready_at_ms = ?10 OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms))
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = ?6 AND owner_node_id = ?4 AND fence = ?5
                            AND expires_at_ms = ?1)"),
                        params![
                            lease_expires_at_ms,
                            now_ms,
                            renewal.incarnation_id,
                            owner_node_id,
                            renewal.owner_epoch,
                            lease_resource,
                            renewal.produced_playable_through_ms,
                            renewal.fetched_through_ms,
                            renewal.media_sequence,
                            MEDIA_SESSION_PUBLICATION_BLOCKED,
                        ],
                    )? == 1
                {
                    tx.execute(
                        &format!("UPDATE cache_consumer_pins
                            SET expires_at_ms = CASE
                                  WHEN expires_at_ms < ?1 THEN ?1 ELSE expires_at_ms END
                          WHERE consumer_kind = 'media_session' AND consumer_id = ?2
                            AND consumer_epoch = ?3 AND expires_at_ms > ?4
                            AND EXISTS (
                                SELECT 1 FROM transcode_cache_locations location
                                 WHERE location.storage_id = cache_consumer_pins.storage_id
                                   AND location.recipe_hash = cache_consumer_pins.recipe_hash
                                   AND location.generation_id = cache_consumer_pins.generation_id
                                   AND location.storage_class = 'shared'
                                   AND location.complete = 1)
                            AND EXISTS (
                                SELECT 1 FROM media_sessions session
                                 WHERE session.incarnation_id = ?2
                                   AND session.owner_node_id = ?5
                                   AND session.owner_epoch = ?3
                                   AND session.state = 'active' AND {live_alias}
                                   AND session.lease_expires_at_ms = ?1
                                   AND (session.publication_ready_at_ms != ?6 OR EXISTS (
                                     SELECT 1 FROM media_playback_pointers pointer
                                      WHERE pointer.{owner_column} = session.{owner_column}
                                        AND pointer.playback_id = session.playback_id
                                        AND pointer.current_incarnation_id = session.incarnation_id))
                                   AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                                     WHERE request.{owner_column} = session.{owner_column}
                                       AND request.incarnation_id = session.incarnation_id
                                       AND request.state = 'starting'
                                       AND (session.publication_ready_at_ms = ?6 OR request.claim_expires_at_ms <= session.lease_expires_at_ms)))"),
                        params![
                            lease_expires_at_ms,
                            renewal.incarnation_id,
                            renewal.owner_epoch,
                            now_ms,
                            owner_node_id,
                            MEDIA_SESSION_PUBLICATION_BLOCKED,
                        ],
                    )?;
                    renewed.push(renewal.incarnation_id);
                }
            }
            tx.commit()?;
            Ok(renewed)
        })
        .await
}

#[cfg(all(test, feature = "hiqlite-store"))]
pub(crate) fn census_local_principal_fragment(
    method: &str,
    parameter: usize,
    table: &str,
    rebuilt: bool,
) -> Option<String> {
    Some(match method {
        "local_owner_predicate" => local_owner_predicate(rebuilt, parameter),
        "live_local_session_predicate" => live_local_session_predicate(rebuilt, table),
        _ => return None,
    })
}

#[cfg(test)]
mod sharing_route_decoder_tests;
