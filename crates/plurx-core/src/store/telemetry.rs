//! The node-local sidecar shared by both durable backends.
//!
//! Playback telemetry, network priors, and fragment indexes all describe what
//! happened on ONE machine, so single-node SQLite carries them as ordinary
//! migrations while a hiqlite voter keeps them in a separate SQLite file:
//! submitting any of them through hiqlite's write API would replicate a local
//! observation via Raft and let one node's answer govern another node's bytes.
//! The module is still named for telemetry because that was the first of the
//! three; the discipline is what it shares, not the subject.

#[cfg(any(test, feature = "hiqlite-store"))]
use std::path::Path;
#[cfg(any(test, feature = "hiqlite-store"))]
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection};

use crate::domain::{
    CredentialGeneration, NetworkPrior, NetworkPriorObservation, PlaybackEvent, PlaybackEventQuery,
    NETWORK_PRIOR_STARVED_TTL_MS,
};
use crate::error::StoreError;

pub(crate) const PLAYBACK_EVENTS_SCHEMA: &str = "
CREATE TABLE playback_events (
    id             INTEGER PRIMARY KEY,
    at_unix_ms     INTEGER NOT NULL,
    user_id        INTEGER,
    session_id     TEXT,
    file_id        INTEGER,
    event          TEXT NOT NULL,
    level          TEXT,
    method         TEXT,
    encoder        TEXT,
    height         INTEGER,
    ms             INTEGER,
    runway_ds      INTEGER,
    bandwidth_kbps INTEGER,
    speed_recent   REAL,
    ahead_seconds  INTEGER,
    suspended      INTEGER,
    hold_reason    TEXT,
    delivered_bps  INTEGER,
    readrate        REAL,
    detail         TEXT,
    attempt        TEXT,
    reason         TEXT,
    ua             TEXT,
    extra          TEXT
) STRICT;
CREATE INDEX playback_events_by_event ON playback_events(event, at_unix_ms);
CREATE INDEX playback_events_by_file ON playback_events(file_id, at_unix_ms);";

/// Old integer-key network priors schema (sidecar v2).
/// Replaced by [`NETWORK_PRIORS_SCHEMA`] in sidecar v3.
pub(crate) const NETWORK_PRIORS_V2_SCHEMA: &str = "
CREATE TABLE network_priors (
    user_id             INTEGER NOT NULL,
    client_class        TEXT NOT NULL,
    network_fingerprint TEXT NOT NULL,
    sustained_kbps      INTEGER,
    worst_rung_height   INTEGER,
    starved_at_ms       INTEGER,
    sample_count        INTEGER NOT NULL DEFAULT 0,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (user_id, client_class, network_fingerprint)
) STRICT;
CREATE INDEX network_priors_by_updated
    ON network_priors(updated_at_ms, user_id, client_class);";

/// New credential-generation-key network priors schema (sidecar v3+).
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) const NETWORK_PRIORS_SCHEMA: &str = "
CREATE TABLE network_priors (
    user_id               INTEGER NOT NULL,
    credential_generation TEXT NOT NULL,
    client_class          TEXT NOT NULL,
    network_fingerprint   TEXT NOT NULL,
    sustained_kbps        INTEGER,
    worst_rung_height     INTEGER,
    starved_at_ms         INTEGER,
    sample_count          INTEGER NOT NULL DEFAULT 0,
    updated_at_ms         INTEGER NOT NULL,
    PRIMARY KEY (credential_generation, client_class, network_fingerprint)
) STRICT;
CREATE INDEX network_priors_by_updated
    ON network_priors(updated_at_ms, user_id, client_class);";

#[cfg(any(test, feature = "hiqlite-store"))]
const SIDECAR_SCHEMA_VERSION: i64 = 12;
pub(crate) const NETWORK_PRIOR_LINK_COLUMNS: &str = "
ALTER TABLE network_priors ADD COLUMN link_worst_rung_height INTEGER;
ALTER TABLE network_priors ADD COLUMN link_starved_at_ms INTEGER;";
const MAX_QUERY_ROWS: i64 = 2_000;
const MAX_PRUNE_ROWS: i64 = 10_000;
const MAX_PRIORS_PER_USER_CLIENT: i64 = 64;

pub(crate) fn insert(conn: &Connection, event: &PlaybackEvent) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT INTO playback_events (
             at_unix_ms, user_id, session_id, file_id, event, level, method,
             encoder, height, ms, runway_ds, bandwidth_kbps, speed_recent,
             ahead_seconds, suspended, hold_reason, delivered_bps, readrate,
             detail, attempt, reason, ua, extra
         ) VALUES (
             ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
             ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23
         )",
        params![
            event.at_unix_ms,
            event.user_id,
            event.session_id,
            event.file_id,
            event.event,
            event.level,
            event.method,
            event.encoder,
            event.height,
            event.ms,
            event.runway_ds,
            event.bandwidth_kbps,
            event.speed_recent,
            event.ahead_seconds,
            event.suspended.map(i64::from),
            event.hold_reason,
            event.delivered_bps,
            event.readrate,
            event.detail,
            event.attempt,
            event.reason,
            event.ua,
            event.extra,
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Retained rows and folded prior observations in ONE transaction.
///
/// The two subjects are separately switchable and stay so: a caller with
/// retention off passes an empty `events`, one with the prior opt-in off
/// passes an empty `observations`, and either side alone still costs one
/// lease. They share the transaction because they share the sidecar's single
/// `Mutex<Connection>` ([`NodeLocalTelemetry::with_conn`]), which is the
/// resource a telemetry burst contends for against fragment-index work.
/// Folding the priors through [`observe_prior`] one observation at a time —
/// which is what a writer looping over its batch does — reacquires that mutex
/// once per event and leaves the per-event contention exactly where it was.
///
/// An observation that cannot name its key or carries no measurement is
/// skipped rather than failing the batch: it is upstream's mistake to make,
/// and the retained events in the same transaction must not be lost to it.
pub(crate) fn insert_batch_with_priors(
    conn: &Connection,
    events: &[PlaybackEvent],
    observations: &[NetworkPriorObservation],
) -> Result<u64, StoreError> {
    let transaction = conn.unchecked_transaction()?;
    for event in events {
        insert(&transaction, event)?;
    }
    for observation in observations {
        if prior_observation_is_usable(observation) {
            fold_prior(&transaction, observation)?;
        }
    }
    transaction.commit()?;
    Ok(events.len() as u64)
}

pub(crate) fn prune(conn: &Connection, before_ms: i64, limit: i64) -> Result<u64, StoreError> {
    if limit <= 0 {
        return Ok(0);
    }
    let limit = limit.min(MAX_PRUNE_ROWS);
    let changed = conn.execute(
        "DELETE FROM playback_events WHERE id IN (
             SELECT id FROM playback_events
             WHERE at_unix_ms < ?1
             ORDER BY at_unix_ms, id
             LIMIT ?2
         )",
        params![before_ms, limit],
    )?;
    u64::try_from(changed).map_err(|error| StoreError::Task(error.to_string()))
}

pub(crate) fn query(
    conn: &Connection,
    query: &PlaybackEventQuery,
) -> Result<Vec<PlaybackEvent>, StoreError> {
    let limit = query.limit.clamp(1, MAX_QUERY_ROWS);
    // The event-name list is bound as one JSON array so the statement text
    // stays constant however many names a caller passes.
    let events = (!query.events.is_empty())
        .then(|| serde_json::to_string(&query.events))
        .transpose()
        .map_err(|error| StoreError::Task(error.to_string()))?;
    let mut statement = conn.prepare(
        "SELECT id, at_unix_ms, user_id, session_id, file_id, event, level,
                method, encoder, height, ms, runway_ds, bandwidth_kbps,
                speed_recent, ahead_seconds, suspended, hold_reason,
                delivered_bps, readrate, detail, attempt, reason, ua, extra
         FROM playback_events
         WHERE (?1 IS NULL OR at_unix_ms >= ?1)
           AND (?2 IS NULL OR event = ?2)
           AND (?4 IS NULL OR at_unix_ms < ?4)
           AND (?5 IS NULL OR event IN (SELECT value FROM json_each(?5)))
         ORDER BY at_unix_ms DESC, id DESC
         LIMIT ?3",
    )?;
    let rows = statement.query_map(
        params![query.since_ms, query.event, limit, query.before_ms, events],
        |row| {
            Ok(PlaybackEvent {
                id: row.get(0)?,
                at_unix_ms: row.get(1)?,
                user_id: row.get(2)?,
                session_id: row.get(3)?,
                file_id: row.get(4)?,
                event: row.get(5)?,
                level: row.get(6)?,
                method: row.get(7)?,
                encoder: row.get(8)?,
                height: row.get(9)?,
                ms: row.get(10)?,
                runway_ds: row.get(11)?,
                bandwidth_kbps: row.get(12)?,
                speed_recent: row.get(13)?,
                ahead_seconds: row.get(14)?,
                suspended: row.get::<_, Option<i64>>(15)?.map(|value| value != 0),
                hold_reason: row.get(16)?,
                delivered_bps: row.get(17)?,
                readrate: row.get(18)?,
                detail: row.get(19)?,
                attempt: row.get(20)?,
                reason: row.get(21)?,
                ua: row.get(22)?,
                extra: row.get(23)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn prior_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NetworkPrior> {
    let sustained_kbps = row
        .get::<_, Option<i64>>(3)?
        .and_then(|value| u32::try_from(value).ok());
    let sample_count = u32::try_from(row.get::<_, i64>(6)?).unwrap_or(u32::MAX);
    Ok(NetworkPrior {
        credential_generation: CredentialGeneration::from(row.get::<_, String>(0)?),
        client_class: row.get(1)?,
        network_fingerprint: row.get(2)?,
        sustained_kbps,
        worst_rung_height: row.get(4)?,
        starved_at_ms: row.get(5)?,
        sample_count,
        updated_at_ms: row.get(7)?,
        link_worst_rung_height: row.get(8)?,
        link_starved_at_ms: row.get(9)?,
    })
}

fn prior_observation_is_usable(observation: &NetworkPriorObservation) -> bool {
    !observation.credential_generation.as_str().trim().is_empty()
        && !observation.client_class.trim().is_empty()
        && !observation.network_fingerprint.trim().is_empty()
        && (observation.throughput_kbps.is_some() || observation.starved_rung_height.is_some())
}

pub(crate) fn observe_prior(
    conn: &Connection,
    observation: &NetworkPriorObservation,
) -> Result<NetworkPrior, StoreError> {
    if !prior_observation_is_usable(observation) {
        return Err(StoreError::Task(
            "network prior observation is missing its key or measurement".to_owned(),
        ));
    }

    let transaction = conn.unchecked_transaction()?;
    let prior = fold_prior(&transaction, observation)?;
    transaction.commit()?;
    Ok(prior)
}

/// The prior fold itself, on a connection that already owns a transaction.
///
/// Split out of [`observe_prior`] so a batch can fold many observations and
/// insert its retained events under ONE transaction; `unchecked_transaction`
/// cannot nest, so the statements had to stop owning their own.
fn fold_prior(
    conn: &Connection,
    observation: &NetworkPriorObservation,
) -> Result<NetworkPrior, StoreError> {
    let transaction = conn;
    // An observation that carries a measured-Link proof is a measured-Link
    // fold: it writes the attributed `link_*` pair (when the proof is fresh)
    // and leaves the legacy `worst_rung_height`/`starved_at_ms` pair exactly
    // as it was. Otherwise an acknowledged Link negative would also cap the
    // legacy Auto policy for the verdict's whole TTL — including after the
    // display-aware policy that asked for it is switched off. Legacy client
    // telemetry never carries a proof, so it folds the legacy pair as before.
    let measured_link_fold = observation.measured_link.is_some();
    let link = observation.measured_link.as_ref().filter(|proof| {
        proof.fresh_at(observation.observed_at_ms)
            && observation
                .starved_rung_height
                .is_some_and(|height| height > 0)
    });
    // The starvation verdict is still the stronger signal while it is fresh —
    // a `min` that a later stall can only lower — but it now expires. Past
    // `NETWORK_PRIOR_STARVED_TTL_MS` from the starvation that set it, the next
    // observation to touch the row retires it: a healthy sample clears the
    // verdict, and a new stall replaces it outright instead of being `min`ed
    // against history the link has since outgrown. Expiry is measured against
    // the observation's own server-stamped time, so it needs no clock here and
    // stays deterministic under test.
    transaction.execute(
        "INSERT INTO network_priors (
             user_id, credential_generation, client_class, network_fingerprint, sustained_kbps,
             worst_rung_height, starved_at_ms, sample_count, updated_at_ms,
             link_worst_rung_height, link_starved_at_ms
         ) VALUES (
             ?1, ?2, ?3, ?4, ?5, ?6,
             CASE WHEN ?6 IS NULL THEN NULL ELSE ?7 END,
             CASE WHEN ?5 IS NULL THEN 0 ELSE 1 END,
             ?7, ?9, ?10
         )
         ON CONFLICT(credential_generation, client_class, network_fingerprint) DO UPDATE SET
             sustained_kbps = CASE
                 WHEN excluded.sustained_kbps IS NULL THEN network_priors.sustained_kbps
                 WHEN network_priors.sustained_kbps IS NULL THEN excluded.sustained_kbps
                 ELSE (network_priors.sustained_kbps * 3 + excluded.sustained_kbps + 2) / 4
             END,
             worst_rung_height = CASE
                 WHEN ?11 THEN network_priors.worst_rung_height
                 WHEN network_priors.starved_at_ms IS NULL
                      OR excluded.updated_at_ms - network_priors.starved_at_ms > ?8
                     THEN excluded.worst_rung_height
                 WHEN excluded.worst_rung_height IS NULL THEN network_priors.worst_rung_height
                 ELSE min(network_priors.worst_rung_height, excluded.worst_rung_height)
             END,
             starved_at_ms = CASE
                 WHEN ?11 THEN network_priors.starved_at_ms
                 WHEN excluded.starved_at_ms IS NOT NULL THEN excluded.starved_at_ms
                 WHEN network_priors.starved_at_ms IS NULL
                      OR excluded.updated_at_ms - network_priors.starved_at_ms > ?8
                     THEN NULL
                 ELSE network_priors.starved_at_ms
             END,
             sample_count = min(
                 network_priors.sample_count
                     + CASE WHEN excluded.sustained_kbps IS NULL THEN 0 ELSE 1 END,
                 4294967295
             ),
             link_worst_rung_height = CASE
                 WHEN excluded.link_starved_at_ms IS NOT NULL
                      AND (network_priors.link_starved_at_ms IS NULL
                           OR excluded.link_starved_at_ms >= network_priors.link_starved_at_ms)
                     THEN CASE
                         WHEN network_priors.link_starved_at_ms IS NULL
                              OR excluded.link_starved_at_ms - network_priors.link_starved_at_ms > ?8
                             THEN excluded.link_worst_rung_height
                         ELSE min(network_priors.link_worst_rung_height, excluded.link_worst_rung_height)
                     END
                 ELSE network_priors.link_worst_rung_height
             END,
             link_starved_at_ms = CASE
                 WHEN excluded.link_starved_at_ms IS NOT NULL
                      AND (network_priors.link_starved_at_ms IS NULL
                           OR excluded.link_starved_at_ms >= network_priors.link_starved_at_ms)
                     THEN excluded.link_starved_at_ms
                 ELSE network_priors.link_starved_at_ms
             END,
             updated_at_ms = excluded.updated_at_ms
         WHERE excluded.updated_at_ms >= network_priors.updated_at_ms",
        params![
            observation.user_id,
            observation.credential_generation.as_str(),
            observation.client_class,
            observation.network_fingerprint,
            observation.throughput_kbps.map(i64::from),
            // A new row from a measured-Link fold starts with no legacy pair.
            observation
                .starved_rung_height
                .filter(|_| !measured_link_fold),
            observation.observed_at_ms,
            NETWORK_PRIOR_STARVED_TTL_MS,
            link.and(observation.starved_rung_height),
            link.map(|proof| proof.completed_at_ms()),
            measured_link_fold,
        ],
    )?;
    transaction.execute(
        "DELETE FROM network_priors
         WHERE (credential_generation, client_class, network_fingerprint) IN (
             SELECT credential_generation, client_class, network_fingerprint FROM network_priors
             WHERE user_id = ?1 AND client_class = ?2
             ORDER BY updated_at_ms DESC, credential_generation DESC, network_fingerprint DESC
             LIMIT -1 OFFSET ?3
           )",
        params![
            observation.user_id,
            observation.client_class,
            MAX_PRIORS_PER_USER_CLIENT,
        ],
    )?;
    let prior = transaction.query_row(
        "SELECT credential_generation, client_class, network_fingerprint, sustained_kbps,
                worst_rung_height, starved_at_ms, sample_count, updated_at_ms,
                link_worst_rung_height, link_starved_at_ms
         FROM network_priors
         WHERE credential_generation = ?1 AND client_class = ?2 AND network_fingerprint = ?3",
        params![
            observation.credential_generation.as_str(),
            observation.client_class,
            observation.network_fingerprint,
        ],
        prior_from_row,
    )?;
    Ok(prior)
}

pub(crate) fn get_prior(
    conn: &Connection,
    credential_generation: &str,
    client_class: &str,
    network_fingerprint: &str,
) -> Result<Option<NetworkPrior>, StoreError> {
    use rusqlite::OptionalExtension;

    conn.query_row(
        "SELECT credential_generation, client_class, network_fingerprint, sustained_kbps,
                worst_rung_height, starved_at_ms, sample_count, updated_at_ms,
                link_worst_rung_height, link_starved_at_ms
         FROM network_priors
         WHERE credential_generation = ?1 AND client_class = ?2 AND network_fingerprint = ?3",
        params![credential_generation, client_class, network_fingerprint],
        prior_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn prune_priors(
    conn: &Connection,
    before_ms: i64,
    limit: i64,
) -> Result<u64, StoreError> {
    if limit <= 0 {
        return Ok(0);
    }
    let changed = conn.execute(
        "DELETE FROM network_priors
         WHERE (credential_generation, client_class, network_fingerprint) IN (
             SELECT credential_generation, client_class, network_fingerprint
             FROM network_priors
             WHERE updated_at_ms < ?1
             ORDER BY updated_at_ms, credential_generation, client_class, network_fingerprint
             LIMIT ?2
         )",
        params![before_ms, limit.min(MAX_PRUNE_ROWS)],
    )?;
    u64::try_from(changed).map_err(|error| StoreError::Task(error.to_string()))
}

/// Whether `name` is already a table in this sidecar.
///
/// The sidecar migration uses this to stay re-runnable against a database an
/// earlier build left half-upgraded.
#[cfg(any(test, feature = "hiqlite-store"))]
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, StoreError> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(any(test, feature = "hiqlite-store"))]
fn table_exists(conn: &Connection, name: &str) -> Result<bool, StoreError> {
    let found: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |row| row.get(0),
    )?;
    Ok(found > 0)
}

/// One hiqlite voter's explicitly node-local telemetry database.
#[derive(Clone)]
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) struct NodeLocalTelemetry {
    conn: Arc<Mutex<Connection>>,
    /// How many times [`Self::with_conn`] has taken `conn`.
    ///
    /// The mutex is the contended resource this sidecar's batching exists to
    /// stop reacquiring per event, so "one batch, one lease" is only a claim
    /// until something counts. One relaxed add per lease is cheaper than the
    /// `spawn_blocking` hop it accompanies, so it is always on rather than
    /// behind `cfg(test)` — a hook that only exists in tests proves the test
    /// build, not this one.
    leases: Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(any(test, feature = "hiqlite-store"))]
impl NodeLocalTelemetry {
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        Self::initialize(Connection::open(path)?)
    }

    fn initialize(conn: Connection) -> Result<Self, StoreError> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current > SIDECAR_SCHEMA_VERSION {
            return Err(StoreError::Migration(format!(
                "telemetry sidecar schema is v{current}, but this binary only knows \
                 v{SIDECAR_SCHEMA_VERSION}"
            )));
        }
        // The schema and the `user_version` that describes it have to commit
        // together. `PRAGMA user_version` writes the database header through
        // the pager, so it rolls back with the DDL when it shares the
        // transaction; stamping it after a separate COMMIT leaves a window
        // where a kill strands a v1 sidecar that already owns `network_priors`,
        // and the next startup re-runs the CREATE and refuses to open at all.
        //
        // Each CREATE is also skipped when its table is already there, so a
        // sidecar torn by a build that predates this stays recoverable instead
        // of failing every restart forever.
        if current < SIDECAR_SCHEMA_VERSION {
            let mut migration = String::from("BEGIN;\n");
            // Only a sidecar below v3 needs the prior table rebuilt. Written as
            // an explicit ceiling rather than as "whatever is not current",
            // because the v4 bump proved the other shape wrong: it let a v3
            // sidecar into this branch, where `current >= 2` is true, and every
            // voter's thirty days of network priors were dropped on the first
            // start of the new build.
            let mut needs_prior_upgrade =
                current < 3 && (current >= 2 || table_exists(&conn, "network_priors")?);
            if !table_exists(&conn, "playback_events")? {
                migration.push_str(PLAYBACK_EVENTS_SCHEMA);
                migration.push('\n');
            }
            if current < 2 && !table_exists(&conn, "network_priors")? {
                // v0/v1: create the legacy integer-key prior table. The
                // upgrade step below handles the v2→v3 transition.
                migration.push_str(NETWORK_PRIORS_V2_SCHEMA);
                migration.push('\n');
                needs_prior_upgrade = true;
            }
            if needs_prior_upgrade {
                // v2→v3: drop the old integer-key prior table and recreate
                // with the credential-generation text key. Old numeric-key
                // rows cannot be translated because the user_id alone is not
                // enough material to recover the credential generation.
                migration.push_str("DROP TABLE IF EXISTS network_priors;\n");
                migration.push_str(NETWORK_PRIORS_SCHEMA);
                migration.push('\n');
            }
            // v4: fragment indexes. Node-local for the same reason as the
            // rows above, and additive, so a v3 sidecar upgrades in place.
            let creating_indexes = !table_exists(&conn, "fragment_indexes")?;
            if creating_indexes {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEXES_SCHEMA);
                migration.push('\n');
            }
            // v5: rendition plans. Additive in the same way, so a v4 sidecar
            // upgrades in place and a v3 one picks up both tables at once.
            if !table_exists(&conn, "rendition_plans")? {
                migration.push_str(crate::store::renditionplan::RENDITION_PLANS_SCHEMA);
                migration.push('\n');
            }
            // v6: the promotion columns.
            //
            // `creating_indexes` is the whole subtlety. Every guard here is
            // evaluated against the connection *before* the batch runs, so a
            // sidecar that is creating `fragment_indexes` in this same batch
            // still reports the table absent — and a guard that asked
            // `table_exists && !column_exists` skipped the ALTER for exactly
            // the case that needs it most, leaving a brand-new sidecar at the
            // v4 shape with a v6 stamp. The create constant is deliberately
            // frozen at its v27 shape so both backends reach one table by one
            // route, which means a fresh sidecar needs this ALTER just as much
            // as an upgraded one.
            if creating_indexes || !column_exists(&conn, "fragment_indexes", "promotion")? {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEXES_PROMOTION_COLUMNS);
                migration.push('\n');
            }
            // v7: re-key `fragment_indexes` on (file_id, argv_fingerprint), so
            // one file can hold an index per copy pipeline a client can ask
            // for (PLAYBACK-CAPS-V2-PLAN §4.7).
            //
            // Guarded on `current < 7` and not on the branch it sits in. The
            // branch is `current < SIDECAR_SCHEMA_VERSION`, which is the same
            // thing today and stops being it the moment a v8 exists: every
            // already-migrated sidecar would then rebuild this table on every
            // upgrade — a full copy of every packed index the voter holds —
            // and a v8 that added a column above this line would watch the
            // rebuild's explicit column list silently drop it again.
            if current < 7 {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEXES_IDENTITY_KEY);
                migration.push('\n');
            }
            // v8: what the indexer learned when it could NOT build an index.
            // Guarded on the table rather than on `current`, for the reason
            // v6's comment gives at length: a sidecar being created in this
            // same batch reports every table absent, and both routes have to
            // arrive at one shape.
            if !table_exists(&conn, "fragment_index_outcomes")? {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEX_OUTCOMES_SCHEMA);
                migration.push('\n');
            }
            // v9: typed retry disposition and bounded diagnostics. A fresh
            // sidecar creates v8 in this same batch, so the version check
            // deliberately includes that route.
            if current < 9
                && (!table_exists(&conn, "fragment_index_outcomes")?
                    || !column_exists(&conn, "fragment_index_outcomes", "typed_code")?)
            {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEX_TYPED_OUTCOMES_SCHEMA);
                migration.push('\n');
            }
            // v10: publication-time structural validation for metadata-only
            // detail status. The historical create/re-key constants remain
            // frozen, so a fresh sidecar needs the ALTER in this same batch
            // just like an upgraded one.
            if creating_indexes || !column_exists(&conn, "fragment_indexes", "validated_revision")?
            {
                migration.push_str(crate::store::fragindex::FRAGMENT_INDEXES_VALIDATION_COLUMN);
                migration.push('\n');
            }
            // v11: old negatives remain unattributed. Both fresh and upgraded
            // sidecars start the measured Link pair at NULL.
            if current < 11 {
                migration.push_str(NETWORK_PRIOR_LINK_COLUMNS);
                migration.push('\n');
            }
            migration.push_str(crate::store::candidate_link::SCHEMA);
            migration.push_str(&format!(
                "PRAGMA user_version = {SIDECAR_SCHEMA_VERSION};\nCOMMIT;"
            ));
            conn.execute_batch(&migration).map_err(|error| {
                StoreError::Migration(format!(
                    "migrating telemetry sidecar from v{current} to \
                     v{SIDECAR_SCHEMA_VERSION}: {error}"
                ))
            })?;
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            leases: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    async fn with_conn<T, F>(&self, operation: F) -> Result<T, StoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        let leases = Arc::clone(&self.leases);
        tokio::task::spawn_blocking(move || {
            leases.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let guard = conn
                .lock()
                .map_err(|_| StoreError::Task("telemetry sidecar mutex poisoned".to_owned()))?;
            operation(&guard)
        })
        .await
        .map_err(|error| StoreError::Task(error.to_string()))?
    }

    /// Connection leases taken so far. See [`Self::leases`]. The count is
    /// kept in every build; only this reader is test-only.
    #[cfg(test)]
    pub(crate) fn leases_taken(&self) -> u64 {
        self.leases.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) async fn record(&self, event: PlaybackEvent) -> Result<i64, StoreError> {
        self.with_conn(move |conn| insert(conn, &event)).await
    }

    /// One lease, one transaction, both subjects. See
    /// [`insert_batch_with_priors`].
    pub(crate) async fn record_batch_with_priors(
        &self,
        events: Vec<PlaybackEvent>,
        observations: Vec<NetworkPriorObservation>,
    ) -> Result<u64, StoreError> {
        self.with_conn(move |conn| insert_batch_with_priors(conn, &events, &observations))
            .await
    }

    pub(crate) async fn prune(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError> {
        self.with_conn(move |conn| prune(conn, before_ms, limit))
            .await
    }

    pub(crate) async fn events(
        &self,
        query_value: PlaybackEventQuery,
    ) -> Result<Vec<PlaybackEvent>, StoreError> {
        self.with_conn(move |conn| query(conn, &query_value)).await
    }

    pub(crate) async fn observe_prior(
        &self,
        observation: NetworkPriorObservation,
    ) -> Result<NetworkPrior, StoreError> {
        self.with_conn(move |conn| observe_prior(conn, &observation))
            .await
    }

    pub(crate) async fn observe_candidate_link(
        &self,
        value: crate::domain::CandidateLinkObservation,
        now: i64,
    ) -> Result<(), StoreError> {
        self.with_conn(move |conn| crate::store::candidate_link::observe(conn, &value, now))
            .await
    }
    pub(crate) async fn candidate_link_prior(
        &self,
        binding: crate::domain::CandidateLinkBinding,
    ) -> Result<Option<crate::domain::CandidateLinkPrior>, StoreError> {
        self.with_conn(move |conn| crate::store::candidate_link::get(conn, &binding))
            .await
    }

    pub(crate) async fn prior(
        &self,
        credential_generation: String,
        client_class: String,
        network_fingerprint: String,
    ) -> Result<Option<NetworkPrior>, StoreError> {
        self.with_conn(move |conn| {
            get_prior(
                conn,
                &credential_generation,
                &client_class,
                &network_fingerprint,
            )
        })
        .await
    }

    pub(crate) async fn prune_priors(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError> {
        self.with_conn(move |conn| prune_priors(conn, before_ms, limit))
            .await
    }

    #[cfg(feature = "hiqlite-store")]
    pub(crate) async fn clear(&self) -> Result<(), StoreError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM playback_events", [])?;
            conn.execute("DELETE FROM network_priors", [])?;
            conn.execute("DELETE FROM fragment_indexes", [])?;
            // Every table this sidecar holds, or the promise that each
            // contract scenario starts empty is only true of the tables
            // somebody remembered. A case that stored a plan under a key a
            // later case reuses would pass on SQLite and fail on hiqlite --
            // backend divergence manufactured by the harness meant to catch
            // it.
            conn.execute("DELETE FROM rendition_plans", [])?;
            conn.execute("DELETE FROM fragment_index_outcomes", [])?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn fragment_index_status(
        &self,
        wanted: Vec<(i64, crate::segplan::SourceIdentity)>,
    ) -> Result<Vec<crate::store::FragmentIndexStatus>, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::status(conn, &wanted))
            .await
    }

    pub(crate) async fn put_fragment_index(
        &self,
        file_id: i64,
        index: crate::segplan::FragmentIndex,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::put(conn, file_id, &index, now_ms))
            .await
    }

    pub(crate) async fn fragment_index(
        &self,
        file_id: i64,
        identity: crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndex>, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::get(conn, file_id, &identity))
            .await
    }

    pub(crate) async fn validate_fragment_index_page(
        &self,
        limit: u32,
    ) -> Result<crate::store::FragmentIndexValidationBackfill, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::validate_page(conn, limit))
            .await
    }

    pub(crate) async fn vod_row_file_ids(&self, limit: i64) -> Result<Vec<i64>, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::vod_row_file_ids(conn, limit))
            .await
    }

    pub(crate) async fn forget_fragment_index(&self, file_id: i64) -> Result<bool, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::forget(conn, file_id))
            .await
    }

    pub(crate) async fn holds_fragment_index_for_source(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<bool, StoreError> {
        self.with_conn(move |conn| {
            crate::store::fragindex::holds_for_source(conn, file_id, source_size, source_mtime)
        })
        .await
    }

    pub(crate) async fn record_fragment_index_outcome(
        &self,
        file_id: i64,
        source: crate::segplan::SourceIdentity,
        refusal: crate::segplan::IndexRefusal,
        reason: String,
        now_ms: i64,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError> {
        self.with_conn(move |conn| {
            crate::store::fragindex::record_outcome(
                conn, file_id, &source, refusal, &reason, now_ms,
            )
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn record_fragment_index_typed_outcome(
        &self,
        file_id: i64,
        source: crate::segplan::SourceIdentity,
        code: crate::content_analysis::IndexFailureCode,
        transient_allowlisted: bool,
        reason: String,
        rows: u32,
        diagnostic: crate::content_analysis::IndexDiagnostic,
        now_ms: i64,
        max_attempts: u32,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError> {
        self.with_conn(move |conn| {
            crate::store::fragindex::record_typed_outcome(
                conn,
                file_id,
                &source,
                code,
                transient_allowlisted,
                &reason,
                rows,
                &diagnostic,
                now_ms,
                max_attempts,
            )
        })
        .await
    }

    pub(crate) async fn fragment_index_outcome(
        &self,
        file_id: i64,
        identity: crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndexOutcome>, StoreError> {
        self.with_conn(move |conn| crate::store::fragindex::outcome(conn, file_id, &identity))
            .await
    }

    /// Store a rendition's plan unless one is already stored under that key.
    /// Answers whether this call is the one that stored it — see
    /// [`crate::store::renditionplan::put_if_absent`] for why this is not an
    /// upsert.
    pub(crate) async fn put_rendition_plan(
        &self,
        rendition_key: String,
        file_id: i64,
        plan: crate::segplan::SegmentPlan,
        source: crate::segplan::SourceIdentity,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        self.with_conn(move |conn| {
            crate::store::renditionplan::put_if_absent(
                conn,
                &rendition_key,
                file_id,
                &plan,
                &source,
                now_ms,
            )
        })
        .await
    }

    pub(crate) async fn rendition_plan(
        &self,
        rendition_key: String,
        source: crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::SegmentPlan>, StoreError> {
        self.with_conn(move |conn| crate::store::renditionplan::get(conn, &rendition_key, &source))
            .await
    }

    pub(crate) async fn forget_rendition_plan(
        &self,
        rendition_key: String,
    ) -> Result<bool, StoreError> {
        self.with_conn(move |conn| crate::store::renditionplan::forget_key(conn, &rendition_key))
            .await
    }

    pub(crate) async fn forget_rendition_plans(&self, file_id: i64) -> Result<usize, StoreError> {
        self.with_conn(move |conn| crate::store::renditionplan::forget_file(conn, file_id))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, at_unix_ms: i64) -> PlaybackEvent {
        PlaybackEvent {
            at_unix_ms,
            event: name.to_owned(),
            ..PlaybackEvent::default()
        }
    }

    fn observation(
        network: &str,
        throughput_kbps: Option<u32>,
        starved_rung_height: Option<i64>,
        at_ms: i64,
    ) -> NetworkPriorObservation {
        NetworkPriorObservation {
            user_id: 42,
            credential_generation: CredentialGeneration::from("test-gen".to_owned()),
            client_class: "safari".to_owned(),
            network_fingerprint: network.to_owned(),
            throughput_kbps,
            starved_rung_height,
            observed_at_ms: at_ms,
            measured_link: None,
        }
    }

    #[tokio::test]
    async fn a05_measured_link_fold_preserves_legacy_isolation_and_completion_age() {
        use crate::domain::{CompletedNetworkTransfer, MeasuredLinkObservation, NetworkPriorCause};
        let root = tempfile::tempdir().expect("root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let mut sample = observation("network", Some(8_000), Some(720), 100_000);
        let legacy = sidecar
            .observe_prior(sample.clone())
            .await
            .expect("fold legacy");
        assert_eq!(legacy.active_starved_rung(100_000), Some(720));
        assert_eq!(legacy.active_link_starved_rung(100_000), None);
        sample.observed_at_ms = 110_000;
        sample.starved_rung_height = Some(1080);
        sample.measured_link = MeasuredLinkObservation::from_completed_transfer(
            NetworkPriorCause::Link,
            CompletedNetworkTransfer {
                body_bytes: 1_000_000,
                body_duration_ms: 1_000,
                completed_at_ms: 105_000,
                network_load: Some(true),
                from_local_cache: Some(false),
                producer_paced: Some(false),
            },
            sample.observed_at_ms,
        );
        let measured = sidecar
            .observe_prior(sample.clone())
            .await
            .expect("fold measured Link");
        // A measured-Link fold leaves the legacy pair exactly as it was:
        // not min'ed, not re-stamped.
        assert_eq!(measured.worst_rung_height, Some(720));
        assert_eq!(measured.starved_at_ms, Some(100_000));
        assert_eq!(measured.active_link_starved_rung(110_000), Some(1080));
        assert_eq!(measured.link_starved_at_ms, Some(105_000));
        // Reusing the same proof after its transfer freshness expires cannot
        // refresh the measured pair — and, carrying a proof, it is still a
        // measured-Link fold, so it does not fold into the legacy pair either.
        sample.observed_at_ms = 121_000;
        sample.starved_rung_height = Some(480);
        let stale = sidecar
            .observe_prior(sample.clone())
            .await
            .expect("fold stale proof");
        assert_eq!(stale.worst_rung_height, Some(720));
        assert_eq!(stale.starved_at_ms, Some(100_000));
        assert_eq!(stale.link_worst_rung_height, Some(1080));
        assert_eq!(stale.link_starved_at_ms, Some(105_000));
        let mut out_of_order = sample.clone();
        out_of_order.observed_at_ms = 115_000;
        out_of_order.starved_rung_height = Some(240);
        assert_eq!(
            sidecar
                .observe_prior(out_of_order)
                .await
                .expect("fold out of order"),
            stale
        );
        sample.measured_link = None;
        sample.observed_at_ms = 105_001 + NETWORK_PRIOR_STARVED_TTL_MS;
        let expired = sidecar
            .observe_prior(sample.clone())
            .await
            .expect("fold expired");
        assert_eq!(
            expired.active_link_starved_rung(sample.observed_at_ms),
            None
        );
        assert_eq!(expired.link_starved_at_ms, Some(105_000));
        let mut rearmed = sample.clone();
        rearmed.starved_rung_height = Some(1440);
        rearmed.measured_link = MeasuredLinkObservation::from_completed_transfer(
            NetworkPriorCause::Link,
            CompletedNetworkTransfer {
                body_bytes: 1_000_000,
                body_duration_ms: 1_000,
                completed_at_ms: rearmed.observed_at_ms,
                network_load: Some(true),
                from_local_cache: Some(false),
                producer_paced: Some(false),
            },
            rearmed.observed_at_ms,
        );
        let renewed = sidecar.observe_prior(rearmed).await.expect("rearm Link");
        assert_eq!(
            renewed.active_link_starved_rung(sample.observed_at_ms),
            Some(1440)
        );
        assert_eq!(renewed.link_starved_at_ms, Some(sample.observed_at_ms));
        sample.credential_generation = CredentialGeneration::from("other-generation".to_owned());
        let other = sidecar
            .observe_prior(sample)
            .await
            .expect("fold other generation");
        assert_eq!(other.link_worst_rung_height, None);
        drop(sidecar);
        let reopened =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("reopen sidecar");
        let retained = reopened
            .prior("test-gen".into(), "safari".into(), "network".into())
            .await
            .expect("read retained Link")
            .expect("retained prior");
        assert_eq!(retained, renewed);
    }

    /// D6 (§9.17): the acknowledged-Link-negative observation — the only
    /// producer of a measured-Link proof, which carries no throughput — folds
    /// the attributed `link_*` pair alone. It must not seed or lower the
    /// legacy starvation pair, or a display-aware acknowledgement would cap
    /// legacy Auto for a week after display-aware is switched off.
    #[tokio::test]
    async fn d6_measured_link_fold_writes_only_the_link_pair() {
        use crate::domain::{CompletedNetworkTransfer, MeasuredLinkObservation, NetworkPriorCause};
        let root = tempfile::tempdir().expect("root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let link_only = |network: &str, rung: i64, at_ms: i64| {
            let mut sample = observation(network, None, Some(rung), at_ms);
            sample.measured_link = MeasuredLinkObservation::from_completed_transfer(
                NetworkPriorCause::Link,
                CompletedNetworkTransfer {
                    body_bytes: 1_000_000,
                    body_duration_ms: 5_000,
                    completed_at_ms: at_ms - 1_000,
                    network_load: Some(true),
                    from_local_cache: Some(false),
                    producer_paced: Some(false),
                },
                at_ms,
            );
            assert!(sample.measured_link.is_some(), "fixture: fresh proof");
            sample
        };
        // A fresh row: only the link pair exists.
        let cold = sidecar
            .observe_prior(link_only("cold", 1080, 200_000))
            .await
            .expect("fold measured Link on a new row");
        assert_eq!(cold.active_link_starved_rung(200_000), Some(1080));
        assert_eq!(cold.link_starved_at_ms, Some(199_000));
        assert_eq!(cold.worst_rung_height, None);
        assert_eq!(cold.starved_at_ms, None);
        assert_eq!(cold.active_starved_rung(200_000), None);
        assert_eq!(cold.sample_count, 0);
        // An existing legacy verdict is neither lowered nor re-stamped.
        let legacy = sidecar
            .observe_prior(observation("warm", Some(8_000), Some(1440), 300_000))
            .await
            .expect("fold legacy");
        assert_eq!(legacy.active_starved_rung(300_000), Some(1440));
        let warm = sidecar
            .observe_prior(link_only("warm", 720, 310_000))
            .await
            .expect("fold measured Link over a legacy verdict");
        assert_eq!(warm.active_link_starved_rung(310_000), Some(720));
        assert_eq!(warm.worst_rung_height, Some(1440));
        assert_eq!(warm.starved_at_ms, Some(300_000));
        assert_eq!(warm.sustained_kbps, legacy.sustained_kbps);
        assert_eq!(warm.sample_count, legacy.sample_count);
        // Even an expired legacy verdict is left for legacy telemetry to
        // retire: this fold does not touch the pair at all.
        let late = 300_001 + NETWORK_PRIOR_STARVED_TTL_MS;
        let after_expiry = sidecar
            .observe_prior(link_only("warm", 480, late))
            .await
            .expect("fold measured Link after the legacy verdict expired");
        assert_eq!(after_expiry.worst_rung_height, Some(1440));
        assert_eq!(after_expiry.starved_at_ms, Some(300_000));
        assert_eq!(after_expiry.active_starved_rung(late), None);
        assert_eq!(after_expiry.active_link_starved_rung(late), Some(480));
    }

    #[test]
    fn a05_completed_link_proof_refuses_other_causes_and_unknown_body_provenance() {
        use crate::domain::{CompletedNetworkTransfer, MeasuredLinkObservation, NetworkPriorCause};
        let transfer = CompletedNetworkTransfer {
            body_bytes: 1_000_000,
            body_duration_ms: 1_000,
            completed_at_ms: 100_000,
            network_load: Some(true),
            from_local_cache: Some(false),
            producer_paced: Some(false),
        };
        let proof = |cause, transfer, now| {
            MeasuredLinkObservation::from_completed_transfer(cause, transfer, now)
        };
        assert!(proof(NetworkPriorCause::Link, transfer, 115_000).is_some());
        for cause in [
            NetworkPriorCause::Encode,
            NetworkPriorCause::Decode,
            NetworkPriorCause::Hold,
            NetworkPriorCause::Authority,
        ] {
            assert!(proof(cause, transfer, 100_000).is_none());
        }
        for bad in [
            CompletedNetworkTransfer {
                body_bytes: 0,
                ..transfer
            },
            CompletedNetworkTransfer {
                body_duration_ms: 0,
                ..transfer
            },
            CompletedNetworkTransfer {
                network_load: None,
                ..transfer
            },
            CompletedNetworkTransfer {
                network_load: Some(false),
                ..transfer
            },
            CompletedNetworkTransfer {
                from_local_cache: None,
                ..transfer
            },
            CompletedNetworkTransfer {
                from_local_cache: Some(true),
                ..transfer
            },
            CompletedNetworkTransfer {
                producer_paced: None,
                ..transfer
            },
            CompletedNetworkTransfer {
                producer_paced: Some(true),
                ..transfer
            },
            CompletedNetworkTransfer {
                completed_at_ms: 100_001,
                ..transfer
            },
        ] {
            assert!(proof(NetworkPriorCause::Link, bad, 100_000).is_none());
        }
        assert!(proof(NetworkPriorCause::Link, transfer, 115_001).is_none());
        assert!(proof(NetworkPriorCause::Link, transfer, i64::MAX).is_none());
    }

    #[test]
    fn a05_v10_sidecar_upgrade_never_attributes_existing_supply_negatives() {
        let conn = Connection::open_in_memory().expect("legacy sidecar");
        conn.execute_batch(NETWORK_PRIORS_SCHEMA)
            .expect("legacy schema");
        conn.execute("INSERT INTO network_priors VALUES (42, 'test-gen', 'safari', 'network', 8000, 720, 100000, 1, 100000)", []).expect("seed legacy negative");
        conn.pragma_update(None, "user_version", 10)
            .expect("legacy version");
        let sidecar = NodeLocalTelemetry::initialize(conn).expect("migrate sidecar");
        let conn = sidecar.conn.lock().expect("sidecar mutex");
        let prior = get_prior(&conn, "test-gen", "safari", "network")
            .expect("read migrated prior")
            .expect("preserved legacy prior");
        assert_eq!(prior.active_starved_rung(100_000), Some(720));
        assert_eq!(prior.active_link_starved_rung(100_000), None);
        assert_eq!(prior.sustained_kbps, Some(8000));
    }

    #[tokio::test]
    async fn a_batch_persists_every_event_in_one_transaction() {
        let root = tempfile::tempdir().expect("sidecar root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let events = (0..64)
            .map(|index| event("sample", index))
            .collect::<Vec<_>>();

        assert_eq!(
            sidecar
                .record_batch_with_priors(events, Vec::new())
                .await
                .expect("batch"),
            64
        );
        assert_eq!(
            sidecar
                .events(PlaybackEventQuery {
                    limit: 64,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("events")
                .len(),
            64
        );
    }

    /// G1: a start attempt and its presentation are ordinary sidecar rows
    /// under their own event names, readable newest-first in pages by time,
    /// and a page can ask for several event names at once (the presented row
    /// and the failure beacons that settle an attempt).
    #[tokio::test]
    async fn start_attempt_rows_are_written_and_paged_newest_first() {
        let root = tempfile::tempdir().expect("sidecar root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let at = 1_700_000_000_000;
        let mut events = Vec::new();
        for index in 0..5 {
            events.push(PlaybackEvent {
                attempt: Some(format!("attempt-{index}")),
                reason: (index == 3).then(|| "startup_timeout".to_owned()),
                method: Some("rolling".to_owned()),
                file_id: Some(7),
                extra: Some(r#"{"elapsed_ms":12}"#.to_owned()),
                ..event("start_attempt", at + index * 1_000)
            });
        }
        events.push(PlaybackEvent {
            attempt: Some("attempt-4".to_owned()),
            ms: Some(1_800),
            ..event("start_presented", at + 4_500)
        });
        events.push(event("stall", at + 4_600));
        sidecar
            .record_batch_with_priors(events, Vec::new())
            .await
            .expect("batch");

        let first = sidecar
            .events(PlaybackEventQuery {
                event: Some("start_attempt".to_owned()),
                limit: 2,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("first page");
        assert_eq!(
            first
                .iter()
                .map(|row| row.attempt.as_deref().expect("attempt id"))
                .collect::<Vec<_>>(),
            ["attempt-4", "attempt-3"]
        );
        assert_eq!(first[1].reason.as_deref(), Some("startup_timeout"));
        let second = sidecar
            .events(PlaybackEventQuery {
                event: Some("start_attempt".to_owned()),
                before_ms: Some(first.last().expect("page row").at_unix_ms),
                limit: 2,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("second page");
        assert_eq!(
            second
                .iter()
                .map(|row| row.attempt.as_deref().expect("attempt id"))
                .collect::<Vec<_>>(),
            ["attempt-2", "attempt-1"],
            "the cursor is exclusive: no row repeats across pages"
        );
        let both = sidecar
            .events(PlaybackEventQuery {
                events: vec!["start_presented".to_owned(), "start_attempt".to_owned()],
                since_ms: Some(at + 4_000),
                limit: 10,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("event-name list");
        assert_eq!(
            both.iter()
                .map(|row| row.event.as_str())
                .collect::<Vec<_>>(),
            ["start_presented", "start_attempt"],
            "an unlisted event name (the stall) is excluded"
        );
        assert_eq!(both[0].ms, Some(1_800));
    }

    /// One batch is one lease even when the network-prior opt-in is on.
    ///
    /// The mutex this counts is the one a telemetry burst shares with
    /// fragment-index work, so "we batch the writes" is worth nothing if the
    /// priors are then folded one observation at a time behind the same
    /// mutex: 64 events with priors enabled would cost 65 acquisitions, which
    /// is the per-event contention the batch exists to remove. The assertion
    /// is on the lease count, not on the row counts, because the row counts
    /// pass either way.
    #[tokio::test]
    async fn a_batch_folds_its_priors_in_the_same_connection_lease() {
        let root = tempfile::tempdir().expect("sidecar root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let events = (0..64)
            .map(|index| event("sample", 1_700_000_000_000 + index))
            .collect::<Vec<_>>();
        let observations = (0..64)
            .map(|index| {
                observation(
                    &format!("192.0.2.{index}/32"),
                    Some(4_000 + index as u32),
                    None,
                    1_700_000_000_000 + index,
                )
            })
            .collect::<Vec<_>>();

        let before = sidecar.leases_taken();
        assert_eq!(
            sidecar
                .record_batch_with_priors(events, observations)
                .await
                .expect("batch with priors"),
            64
        );
        assert_eq!(
            sidecar.leases_taken() - before,
            1,
            "64 events and 64 prior folds must cost one sidecar lease, not one per event"
        );

        assert_eq!(
            sidecar
                .events(PlaybackEventQuery {
                    limit: 128,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("events")
                .len(),
            64
        );
        for index in [0_i64, 17, 63] {
            let prior = sidecar
                .prior(
                    "test-gen".to_owned(),
                    "safari".to_owned(),
                    format!("192.0.2.{index}/32"),
                )
                .await
                .expect("prior read")
                .expect("folded prior");
            assert_eq!(prior.sustained_kbps, Some(4_000 + index as u32));
        }
    }

    /// Retention off and priors on still costs one lease, and writes only the
    /// prior. The two switches are independent; the lease is shared.
    #[tokio::test]
    async fn a_prior_only_batch_writes_no_rows_and_still_takes_one_lease() {
        let root = tempfile::tempdir().expect("sidecar root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let observations = (0..8)
            .map(|index| {
                observation(
                    &format!("198.51.100.{index}/32"),
                    Some(2_000),
                    None,
                    1_700_000_000_000 + index,
                )
            })
            .collect::<Vec<_>>();

        let before = sidecar.leases_taken();
        assert_eq!(
            sidecar
                .record_batch_with_priors(Vec::new(), observations)
                .await
                .expect("prior-only batch"),
            0
        );
        assert_eq!(sidecar.leases_taken() - before, 1);
        assert!(sidecar
            .events(PlaybackEventQuery {
                limit: 8,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("events")
            .is_empty());
        assert!(sidecar
            .prior(
                "test-gen".to_owned(),
                "safari".to_owned(),
                "198.51.100.3/32".to_owned(),
            )
            .await
            .expect("prior read")
            .is_some());
    }

    /// An unusable observation is skipped, not allowed to discard the
    /// retained events that share its transaction.
    #[tokio::test]
    async fn an_unusable_observation_does_not_take_the_batch_down_with_it() {
        let root = tempfile::tempdir().expect("sidecar root");
        let sidecar =
            NodeLocalTelemetry::open(&root.path().join("telemetry.db")).expect("open sidecar");
        let mut broken = observation("203.0.113.0/24", None, None, 1_700_000_000_000);
        broken.client_class = String::new();

        assert_eq!(
            sidecar
                .record_batch_with_priors(vec![event("sample", 1)], vec![broken])
                .await
                .expect("batch survives an unusable observation"),
            1
        );
        assert_eq!(
            sidecar
                .events(PlaybackEventQuery {
                    limit: 8,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("events")
                .len(),
            1
        );
    }

    fn prior_connection() -> Connection {
        // The current sidecar shape: the v3 table plus v11's Link pair, which
        // `observe_prior` writes on every observation.
        let conn = Connection::open_in_memory().expect("prior connection");
        conn.execute_batch(NETWORK_PRIORS_SCHEMA)
            .expect("prior schema");
        conn.execute_batch(NETWORK_PRIOR_LINK_COLUMNS)
            .expect("prior link columns");
        conn
    }

    #[test]
    fn prior_updates_use_a_conservative_ewma_and_lowest_starved_rung() {
        let conn = prior_connection();
        let first = observe_prior(
            &conn,
            &observation("192.0.2.0/24", Some(8_000), Some(1080), 100),
        )
        .expect("first observation");
        assert_eq!(first.sustained_kbps, Some(8_000));
        assert_eq!(first.worst_rung_height, Some(1080));

        let second = observe_prior(
            &conn,
            &observation("192.0.2.0/24", Some(4_000), Some(720), 200),
        )
        .expect("second observation");
        assert_eq!(second.sustained_kbps, Some(7_000));
        assert_eq!(second.worst_rung_height, Some(720));
        assert_eq!(second.sample_count, 2);

        let stale = observe_prior(
            &conn,
            &observation("192.0.2.0/24", Some(100), Some(360), 99),
        )
        .expect("stale observation returns current row");
        assert_eq!(stale, second, "late telemetry must not rewrite the prior");
    }

    /// The verdict has to be able to expire. As a permanent monotonic `min` it
    /// made one transient stall cap a tuple for the row's whole life, and
    /// because every observation refreshes `updated_at_ms`, retention never
    /// rescued an actively used row either.
    #[test]
    fn a_starvation_verdict_ages_out_and_a_later_stall_re_arms_it() {
        let conn = prior_connection();
        let starved = observe_prior(
            &conn,
            &observation("192.0.2.0/24", Some(4_000), Some(1080), 1_000),
        )
        .expect("starved observation");
        assert_eq!(starved.worst_rung_height, Some(1080));
        assert_eq!(starved.starved_at_ms, Some(1_000));

        // Healthy traffic inside the horizon keeps the verdict, and keeps its
        // original stamp rather than sliding the horizon forward.
        let within = observe_prior(
            &conn,
            &observation(
                "192.0.2.0/24",
                Some(20_000),
                None,
                1_000 + NETWORK_PRIOR_STARVED_TTL_MS,
            ),
        )
        .expect("observation inside the horizon");
        assert_eq!(within.worst_rung_height, Some(1080));
        assert_eq!(within.starved_at_ms, Some(1_000));

        // The first observation past the horizon retires it.
        let expired = observe_prior(
            &conn,
            &observation(
                "192.0.2.0/24",
                Some(20_000),
                None,
                1_001 + NETWORK_PRIOR_STARVED_TTL_MS,
            ),
        )
        .expect("observation past the horizon");
        assert_eq!(expired.worst_rung_height, None);
        assert_eq!(expired.starved_at_ms, None);
        assert!(
            expired.sustained_kbps.is_some_and(|kbps| kbps > 4_000),
            "retiring the verdict must not disturb the throughput estimate"
        );

        // A genuinely still-bad link re-arms it, and a verdict recorded after
        // the old one expired replaces it instead of being `min`ed against
        // history the link has since outgrown.
        let rearmed = observe_prior(
            &conn,
            &observation(
                "192.0.2.0/24",
                None,
                Some(720),
                2_000 + NETWORK_PRIOR_STARVED_TTL_MS,
            ),
        )
        .expect("re-armed observation");
        assert_eq!(rearmed.worst_rung_height, Some(720));
        assert_eq!(
            rearmed.starved_at_ms,
            Some(2_000 + NETWORK_PRIOR_STARVED_TTL_MS)
        );

        let raised = observe_prior(
            &conn,
            &observation(
                "192.0.2.0/24",
                None,
                Some(1080),
                3_000 + NETWORK_PRIOR_STARVED_TTL_MS,
            ),
        )
        .expect("higher starvation inside the horizon");
        assert_eq!(
            raised.worst_rung_height,
            Some(720),
            "inside the horizon the lowest starved rung still wins"
        );
        assert_eq!(
            raised.starved_at_ms,
            Some(3_000 + NETWORK_PRIOR_STARVED_TTL_MS),
            "any starvation is evidence the link still starves, so it re-stamps"
        );

        let replaced = observe_prior(
            &conn,
            &observation(
                "192.0.2.0/24",
                None,
                Some(1080),
                3_001 + 2 * NETWORK_PRIOR_STARVED_TTL_MS,
            ),
        )
        .expect("starvation past the horizon");
        assert_eq!(
            replaced.worst_rung_height,
            Some(1080),
            "an expired verdict is replaced, not min'd"
        );
    }

    #[test]
    fn the_expiry_horizon_is_the_one_the_consult_reads() {
        use crate::domain::NetworkPrior;

        let prior = NetworkPrior {
            worst_rung_height: Some(720),
            starved_at_ms: Some(1_000),
            ..NetworkPrior::default()
        };
        assert_eq!(
            prior.active_starved_rung(1_000 + NETWORK_PRIOR_STARVED_TTL_MS),
            Some(720)
        );
        assert_eq!(
            prior.active_starved_rung(1_001 + NETWORK_PRIOR_STARVED_TTL_MS),
            None
        );
        assert_eq!(
            NetworkPrior {
                starved_at_ms: None,
                ..prior.clone()
            }
            .active_starved_rung(1_000),
            None,
            "an unstamped verdict must not bind forever"
        );
        assert_eq!(
            prior.active_starved_rung(0),
            Some(720),
            "a backwards clock step must not retire a fresh verdict"
        );
    }

    #[test]
    fn priors_are_cardinality_bounded_and_pruned_in_bounded_batches() {
        let conn = prior_connection();
        for octet in 0..=64 {
            let network = format!("192.0.{octet}.0/24");
            observe_prior(&conn, &observation(&network, Some(1_000), None, octet + 1))
                .expect("observation");
        }
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM network_priors", [], |row| row.get(0))
            .expect("count priors");
        assert_eq!(count, MAX_PRIORS_PER_USER_CLIENT);
        assert!(get_prior(&conn, "test-gen", "safari", "192.0.0.0/24")
            .expect("oldest lookup")
            .is_none());

        assert_eq!(prune_priors(&conn, 40, 3).expect("bounded prune"), 3);
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM network_priors", [], |row| row.get(0))
            .expect("remaining priors");
        assert_eq!(remaining, MAX_PRIORS_PER_USER_CLIENT - 3);
    }

    #[test]
    fn prior_bound_spans_credential_generations_without_warming_the_replacement() {
        let conn = prior_connection();
        for generation in ["old-gen", "middle-gen"] {
            for network in 0..40 {
                let mut sample = observation(
                    &format!("192.0.{network}.0/24"),
                    Some(1_000),
                    None,
                    network + if generation == "old-gen" { 1 } else { 101 },
                );
                sample.credential_generation = CredentialGeneration::from(generation.to_owned());
                observe_prior(&conn, &sample).expect("rotated-generation observation");
            }
        }

        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM network_priors WHERE user_id = 42 AND client_class = 'safari'",
                [],
                |row| row.get(0),
            )
            .expect("count priors across generations");
        assert_eq!(count, MAX_PRIORS_PER_USER_CLIENT);
        assert!(get_prior(&conn, "new-gen", "safari", "192.0.39.0/24")
            .expect("new generation lookup")
            .is_none());
    }

    #[tokio::test]
    async fn sidecar_survives_reopen_and_does_not_share_rows() {
        let root = tempfile::tempdir().expect("sidecar root");
        let first_path = root.path().join("node-1.db");
        let second_path = root.path().join("node-2.db");
        let first = NodeLocalTelemetry::open(&first_path).expect("first sidecar");
        first.record(event("ttff", 10)).await.expect("record");
        drop(first);

        let reopened = NodeLocalTelemetry::open(&first_path).expect("reopen first");
        assert_eq!(
            reopened
                .events(PlaybackEventQuery {
                    limit: 10,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("read reopened")
                .len(),
            1
        );
        let second = NodeLocalTelemetry::open(&second_path).expect("second sidecar");
        assert!(second
            .events(PlaybackEventQuery {
                limit: 10,
                ..PlaybackEventQuery::default()
            })
            .await
            .expect("read second")
            .is_empty());
    }

    #[tokio::test]
    async fn sidecar_status_projects_validated_metadata_without_unpacking() {
        let directory = tempfile::tempdir().expect("owned sidecar");
        let path = directory.path().join("telemetry.db");
        let sidecar = NodeLocalTelemetry::open(&path).expect("sidecar");
        let source = crate::segplan::SourceIdentity::new(4096, 100, "projection-fixture");
        let index = crate::segplan::FragmentIndex::new(
            1000,
            vec![
                crate::segplan::IndexRow {
                    dts: 0,
                    first_cto: None,
                    duration: 1000,
                    bytes: 100,
                    video_bytes: 90,
                    class: crate::fmp4::CutClass::CleanIdr,
                };
                4100
            ],
            "fixture",
            source.clone(),
        );
        sidecar
            .put_fragment_index(42, index, 1)
            .await
            .expect("publish");
        let counter = crate::store::fragment_index_unpack_counter(&path);
        let before = counter.load(std::sync::atomic::Ordering::Relaxed);
        assert!(sidecar
            .fragment_index(42, source.clone())
            .await
            .expect("full-reader control")
            .is_some());
        assert_eq!(
            counter.load(std::sync::atomic::Ordering::Relaxed),
            before + 1
        );
        let before = counter.load(std::sync::atomic::Ordering::Relaxed);
        let wanted = vec![(42, source.clone()), (43, source.clone())];
        let answers = sidecar
            .fragment_index_status(wanted.clone())
            .await
            .expect("projection");
        assert_eq!(answers[0].presence, crate::store::IndexPresence::Ready);
        assert_eq!(answers[0].fragments, 4100);
        assert_eq!(answers[1].presence, crate::store::IndexPresence::Absent);
        assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), before);
        let conn = Connection::open(&path).expect("legacy fixture connection");
        conn.execute("UPDATE fragment_indexes SET validated_revision = 0", [])
            .expect("legacy");
        assert_eq!(
            sidecar
                .fragment_index_status(wanted)
                .await
                .expect("legacy projection")[0]
                .presence,
            crate::store::IndexPresence::Unverified
        );
        assert_eq!(
            conn.query_row("SELECT count(*) FROM fragment_indexes", [], |r| r
                .get::<_, i64>(0))
                .expect("retained"),
            1
        );
    }

    #[tokio::test]
    async fn a_brand_new_sidecar_gets_every_column_the_reader_asks_for() {
        // The guard's whole subtlety, pinned. Every migration guard is
        // evaluated against the connection *before* the batch runs, so a
        // sidecar creating `fragment_indexes` in that same batch still reports
        // the table absent -- and a guard that asked `table_exists &&
        // !column_exists` skipped the ALTER for exactly the case that needs it
        // most, leaving a brand-new sidecar at the old shape carrying a
        // current stamp. Nothing noticed until the first read of a v6 column
        // on a fresh cluster node.
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        let fresh = NodeLocalTelemetry::open(&path).expect("a brand-new sidecar");

        // A round trip through the columns the create constant does not carry.
        // `put` writes them and `get` selects them by name, so either half
        // missing is a hard error rather than a wrong answer.
        let index = crate::segplan::FragmentIndex::new(
            16_000,
            vec![crate::segplan::IndexRow {
                dts: 0,
                first_cto: None,
                duration: 28_016,
                bytes: 104_452,
                video_bytes: 103_836,
                class: crate::fmp4::CutClass::CleanIdr,
            }],
            "abc123",
            crate::segplan::SourceIdentity::new(4_096, 1_700_000_000_000, "fingerprint"),
        );
        fresh
            .put_fragment_index(42, index, 1_700_000_000_000)
            .await
            .expect("a fresh sidecar must accept an index");
        assert!(fresh
            .fragment_index(
                42,
                crate::segplan::SourceIdentity::new(4_096, 1_700_000_000_000, "fingerprint"),
            )
            .await
            .expect("a fresh sidecar must be able to read one back")
            .is_some());
    }

    #[test]
    fn sidecar_refuses_a_future_schema_version() {
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        let conn = Connection::open(&path).expect("seed sidecar");
        conn.pragma_update(None, "user_version", SIDECAR_SCHEMA_VERSION + 1)
            .expect("future version");
        drop(conn);
        let error = NodeLocalTelemetry::open(&path)
            .err()
            .expect("future sidecar schema must be refused");
        // The literal is the point: the error text is itself formatted from
        // `SIDECAR_SCHEMA_VERSION`, so an assertion built from the same
        // constant can never fail on a bump. Update it by hand, deliberately,
        // exactly as the single-node backend's `assert_eq!(version, 37)` is.
        assert!(error.to_string().contains("only knows v12"), "{error}");
    }

    #[tokio::test]
    async fn sidecar_v3_keeps_its_network_priors_across_the_v4_upgrade() {
        // Every other upgrade test starts at v1, which is why the v4 bump could
        // drop a v3 sidecar's priors without one of them noticing.
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        {
            let conn = Connection::open(&path).expect("seed a v3 sidecar");
            conn.execute_batch(PLAYBACK_EVENTS_SCHEMA).expect("events");
            conn.execute_batch(NETWORK_PRIORS_SCHEMA).expect("priors");
            // Written with the v3 column list rather than through today's
            // `observe_prior`, which also writes v11's Link pair: a v3 voter
            // could only have written these columns.
            conn.execute(
                "INSERT INTO network_priors (
                     user_id, credential_generation, client_class, network_fingerprint,
                     sustained_kbps, worst_rung_height, starved_at_ms, sample_count,
                     updated_at_ms
                 ) VALUES (42, 'test-gen', 'safari', 'home', 12000, NULL, NULL, 1,
                           1700000000000)",
                [],
            )
            .expect("record a prior the way a v3 voter would");
            conn.pragma_update(None, "user_version", 3)
                .expect("stamp v3");
        }

        let upgraded = NodeLocalTelemetry::open(&path).expect("upgrade to v4");
        let prior = upgraded
            .prior(
                "test-gen".to_owned(),
                "safari".to_owned(),
                "home".to_owned(),
            )
            .await
            .expect("read the prior back");
        assert!(
            prior.is_some(),
            "a v3 sidecar's network priors must survive the v4 upgrade: they are \
             thirty days of per-voter history and nothing rebuilds them"
        );

        let conn = Connection::open(&path).expect("inspect");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SIDECAR_SCHEMA_VERSION);
        assert!(table_exists(&conn, "fragment_indexes").expect("table check"));
        assert!(table_exists(&conn, "rendition_plans").expect("table check"));
    }

    #[tokio::test]
    async fn sidecar_v4_keeps_everything_it_has_across_the_later_upgrades() {
        // The v4 bump is what dropped a v3 sidecar's priors, and it did so
        // because every upgrade test then started at v1. This one starts at
        // v4, so the next bump cannot repeat it — and it checks the fragment
        // index too, which v4 was the first sidecar to hold.
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        {
            let conn = Connection::open(&path).expect("seed a v4 sidecar");
            conn.execute_batch(PLAYBACK_EVENTS_SCHEMA).expect("events");
            conn.execute_batch(NETWORK_PRIORS_SCHEMA).expect("priors");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_SCHEMA)
                .expect("indexes");
            // Written with the v4 column list rather than through today's
            // `observe_prior`, which also writes v11's Link pair: a v4 voter
            // could only have written these columns.
            conn.execute(
                "INSERT INTO network_priors (
                     user_id, credential_generation, client_class, network_fingerprint,
                     sustained_kbps, worst_rung_height, starved_at_ms, sample_count,
                     updated_at_ms
                 ) VALUES (42, 'test-gen', 'safari', 'home', 12000, NULL, NULL, 1,
                           1700000000000)",
                [],
            )
            .expect("record a prior the way a v4 voter would");
            // Written with the v4 column list rather than through today's
            // `put`, because that is what a v4 binary could actually have
            // written -- and the point of the test is that those rows survive.
            conn.execute(
                "INSERT INTO fragment_indexes (
                     file_id, source_size, source_mtime, argv_fingerprint,
                     segplan_version, timescale, init_sha256, fragments,
                     rows_packed, built_at_ms
                 ) VALUES (42, 4096, 1700000000000, 'fingerprint', 2, 16000,
                           'abc123', 1, X'00', 1700000000000)",
                [],
            )
            .expect("record an index the way a v4 voter would");
            conn.pragma_update(None, "user_version", 4)
                .expect("stamp v4");
        }

        let upgraded = NodeLocalTelemetry::open(&path).expect("upgrade to v5");
        assert!(
            upgraded
                .prior(
                    "test-gen".to_owned(),
                    "safari".to_owned(),
                    "home".to_owned(),
                )
                .await
                .expect("read the prior back")
                .is_some(),
            "a v4 sidecar's network priors must survive the v5 upgrade"
        );
        // The index TABLE must survive -- dropping it is the v4-bump
        // regression this test exists for. The index ROW is a different
        // question: it was written at `segplan_version` 2, and v3 added the
        // promotion inputs a served init is built from. A v2 row cannot answer
        // what those are, so it is refused and rebuilt rather than read, and
        // that refusal is the point rather than a loss.
        let rows: i64 = upgraded
            .with_conn(|conn| {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM fragment_indexes", [], |row| {
                        row.get(0)
                    })?,
                )
            })
            .await
            .expect("count the surviving rows");
        assert_eq!(
            rows, 1,
            "the upgrade must not drop the fragment index table -- that is the \
             v4 regression this test exists for"
        );
        assert!(
            upgraded
                .fragment_index(
                    42,
                    crate::segplan::SourceIdentity::new(4_096, 1_700_000_000_000, "fingerprint"),
                )
                .await
                .expect("read the index back")
                .is_none(),
            "and a pre-v3 index is refused rather than read, because it cannot \
             say what promotion must copy into every generation's init"
        );

        let conn = Connection::open(&path).expect("inspect");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SIDECAR_SCHEMA_VERSION);
        assert!(table_exists(&conn, "rendition_plans").expect("table check"));
    }

    #[tokio::test]
    async fn sidecar_v6_gains_a_second_pipeline_per_file_without_losing_the_first() {
        // v7 re-keys `fragment_indexes` on (file_id, argv_fingerprint) so a
        // Dolby Vision title can hold the preserved envelope and the stripped
        // one at once. It is a table rebuild, so the row that was already
        // there is the thing most at risk.
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        {
            let conn = Connection::open(&path).expect("seed a v6 sidecar");
            conn.execute_batch(PLAYBACK_EVENTS_SCHEMA).expect("events");
            conn.execute_batch(NETWORK_PRIORS_SCHEMA).expect("priors");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_SCHEMA)
                .expect("indexes");
            conn.execute_batch(crate::store::renditionplan::RENDITION_PLANS_SCHEMA)
                .expect("plans");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_PROMOTION_COLUMNS)
                .expect("promotion columns");
            conn.execute(
                "INSERT INTO fragment_indexes (
                     file_id, source_size, source_mtime, argv_fingerprint,
                     segplan_version, timescale, init_sha256, fragments,
                     rows_packed, built_at_ms, promotion, parameter_sets_constant
                 ) VALUES (42, 4096, 1700000000000, 'stripped', ?1, 16000,
                           'abc123', 1, X'00', 1700000000000, '{}', 1)",
                rusqlite::params![i64::from(crate::segplan::SEGPLAN_VERSION)],
            )
            .expect("record an index the way a v6 voter would");
            conn.pragma_update(None, "user_version", 6)
                .expect("stamp v6");
        }

        let upgraded = NodeLocalTelemetry::open(&path).expect("upgrade to v7");
        let held: Vec<String> = upgraded
            .with_conn(|conn| {
                let mut statement = conn
                    .prepare("SELECT argv_fingerprint FROM fragment_indexes WHERE file_id = 42")?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await
            .expect("read the surviving fingerprints");
        assert_eq!(
            held,
            vec!["stripped".to_owned()],
            "the rebuild must carry the v6 row across: an existing index is \
             still a true statement about the pipeline it names, and dropping \
             it would re-index a whole library for nothing"
        );

        let conn = Connection::open(&path).expect("inspect");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SIDECAR_SCHEMA_VERSION);
        let key: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='fragment_indexes'",
                [],
                |row| row.get(0),
            )
            .expect("table definition");
        assert!(
            key.contains("PRIMARY KEY (file_id, argv_fingerprint)"),
            "the upgraded table must be keyed by pipeline as well as file, or \
             a second identity silently overwrites the first: {key}"
        );
        // And the whole point: a second pipeline for the same file now fits.
        conn.execute(
            "INSERT INTO fragment_indexes (
                 file_id, source_size, source_mtime, argv_fingerprint,
                 segplan_version, timescale, init_sha256, fragments,
                 rows_packed, built_at_ms, promotion, parameter_sets_constant
             ) VALUES (42, 4096, 1700000000000, 'preserved', 9, 16000,
                       'def456', 1, X'00', 1700000000001, '{}', 1)",
            [],
        )
        .expect("a second pipeline for the same file");
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM fragment_indexes WHERE file_id = 42",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 2);
    }

    /// v8 adds the table that says why a pipeline has NO index, and an
    /// already-migrated sidecar has to get it.
    ///
    /// The version stamp is not evidence: it is written unconditionally at the
    /// end of the batch whichever guards fired, so `assert_eq!(version,
    /// SIDECAR_SCHEMA_VERSION)` passes on a sidecar that gained no table at
    /// all. This starts from a genuine v7 — every table a v7 held, stamped 7 —
    /// and asserts the table is there and usable afterwards.
    #[tokio::test]
    async fn sidecar_v7_gains_the_outcome_table_it_had_no_way_to_record() {
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        {
            let conn = Connection::open(&path).expect("seed a v7 sidecar");
            conn.execute_batch(PLAYBACK_EVENTS_SCHEMA).expect("events");
            conn.execute_batch(NETWORK_PRIORS_SCHEMA).expect("priors");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_SCHEMA)
                .expect("indexes");
            conn.execute_batch(crate::store::renditionplan::RENDITION_PLANS_SCHEMA)
                .expect("plans");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_PROMOTION_COLUMNS)
                .expect("promotion columns");
            conn.execute_batch(crate::store::fragindex::FRAGMENT_INDEXES_IDENTITY_KEY)
                .expect("identity key");
            conn.pragma_update(None, "user_version", 7)
                .expect("v7 marker");
        }
        assert!(
            !table_exists(
                &Connection::open(&path).expect("inspect"),
                "fragment_index_outcomes"
            )
            .expect("table check"),
            "the fixture must start without the table this test is about"
        );

        let upgraded = NodeLocalTelemetry::open(&path).expect("upgrade to v8");
        let recorded = upgraded
            .record_fragment_index_outcome(
                42,
                crate::segplan::SourceIdentity::new(4_096, 1_700_000_000_000, "stripped"),
                crate::segplan::IndexRefusal::Unsupported,
                "no parseable keyframes".to_owned(),
                1_700_000_000_000,
            )
            .await
            .expect("an upgraded sidecar can record a refusal");
        assert_eq!(recorded.next_attempt_at_ms, i64::MAX);

        let conn = Connection::open(&path).expect("inspect");
        assert_eq!(
            conn.query_row::<i64, _, _>("PRAGMA user_version", [], |row| row.get(0))
                .expect("version"),
            SIDECAR_SCHEMA_VERSION
        );
        assert!(table_exists(&conn, "fragment_index_outcomes").expect("table check"));
        assert!(
            column_exists(&conn, "fragment_indexes", "validated_revision")
                .expect("validation-column check"),
            "an upgraded sidecar must gain the M1 validation marker"
        );
    }

    #[tokio::test]
    async fn sidecar_v1_migrates_network_priors_without_losing_events() {
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        let conn = Connection::open(&path).expect("seed sidecar");
        conn.execute_batch(PLAYBACK_EVENTS_SCHEMA)
            .expect("v1 telemetry schema");
        conn.execute(
            "INSERT INTO playback_events (at_unix_ms, event) VALUES (10, 'ttff')",
            [],
        )
        .expect("seed event");
        conn.pragma_update(None, "user_version", 1)
            .expect("v1 marker");
        drop(conn);

        let sidecar = NodeLocalTelemetry::open(&path).expect("migrate sidecar");
        assert_eq!(
            sidecar
                .events(PlaybackEventQuery {
                    limit: 10,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("preserved events")
                .len(),
            1
        );
        let prior = sidecar
            .observe_prior(observation("192.0.2.0/24", Some(5_000), None, 20))
            .await
            .expect("v2 prior");
        assert_eq!(prior.sustained_kbps, Some(5_000));
        assert_eq!(
            sidecar
                .prior(
                    "test-gen".to_owned(),
                    "safari".to_owned(),
                    "192.0.2.0/24".to_owned()
                )
                .await
                .expect("read migrated prior"),
            Some(prior)
        );
        assert_eq!(
            sidecar
                .prune_priors(21, 1)
                .await
                .expect("prune migrated prior"),
            1
        );
    }

    /// A sidecar killed between the v1→v2 DDL commit and its `user_version`
    /// stamp must still open. Before the migration became one transaction that
    /// skips a table it already has, this state made every subsequent startup
    /// fail with `table network_priors already exists` — a voter that could
    /// never boot again.
    #[tokio::test]
    async fn sidecar_recovers_from_an_interrupted_v1_migration() {
        let directory = tempfile::tempdir().expect("sidecar directory");
        let path = directory.path().join("telemetry.db");
        let conn = Connection::open(&path).expect("seed sidecar");
        conn.execute_batch(PLAYBACK_EVENTS_SCHEMA)
            .expect("v1 telemetry schema");
        conn.execute(
            "INSERT INTO playback_events (at_unix_ms, event) VALUES (10, 'ttff')",
            [],
        )
        .expect("seed event");
        // The interrupted upgrade: the old integer-key table is committed,
        // the version is not.
        conn.execute_batch(NETWORK_PRIORS_V2_SCHEMA)
            .expect("committed v2 table");
        conn.execute(
            "INSERT INTO network_priors              (user_id, client_class, network_fingerprint, sustained_kbps,               worst_rung_height, starved_at_ms, sample_count, updated_at_ms)              VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
            rusqlite::params![15, "safari", "192.0.2.0/24", 4_000i64, 720i64, 15i64, 15i64],
        )
        .expect("seed prior");
        conn.pragma_update(None, "user_version", 1)
            .expect("stale v1 marker");
        drop(conn);

        let sidecar = NodeLocalTelemetry::open(&path).expect("repair interrupted migration");
        assert_eq!(
            sidecar
                .events(PlaybackEventQuery {
                    limit: 10,
                    ..PlaybackEventQuery::default()
                })
                .await
                .expect("preserved events")
                .len(),
            1
        );
        // The old integer-key prior is dropped because the user_id alone is
        // not enough material to recover the credential generation.
        assert!(
            sidecar
                .prior(
                    "test-gen".to_owned(),
                    "safari".to_owned(),
                    "192.0.2.0/24".to_owned()
                )
                .await
                .expect("read old prior")
                .is_none(),
            "old integer-key prior rows must be dropped, not translated"
        );

        // The repair finished the upgrade rather than leaving it to be retried
        // on every restart.
        let stamped = Connection::open(&path).expect("reopen sidecar");
        let version: i64 = stamped
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("stamped version");
        assert_eq!(version, SIDECAR_SCHEMA_VERSION);
    }
}
