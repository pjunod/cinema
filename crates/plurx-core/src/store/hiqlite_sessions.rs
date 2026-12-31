//! Replicated idempotency, ownership, and routing for live HLS sessions.

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::{Param, Row};

use super::hiqlite::{database_error, timeout_store, validate_sql, HiqliteAuthStore};
use super::MediaSessionStore;
use crate::cluster::coordination::removed_job_owner_key;
use crate::domain::{
    MediaSessionActivation, MediaSessionActivationOutcome, MediaSessionActivationSettlement,
    MediaSessionEnd, MediaSessionPreparationAbortRequest, MediaSessionPreparationCommitRequest,
    MediaSessionProjectionCompletion, MediaSessionRenewal, MediaSessionRequestClaim,
    MediaSessionRoute, MediaSessionTakeover, MediaSessionTakeoverCursor, MediaSessionTerminalAck,
    OwnedMediaSessionLease, MEDIA_SESSION_DRAIN_MS, MEDIA_SESSION_HANDOFF_SAFETY_WINDOW_MS,
    MEDIA_SESSION_PUBLICATION_BLOCKED,
};
use crate::error::StoreError;

use crate::store::adaptive_resource_attempts::{
    schema as attempt_schema, transactions as attempts,
};

attempts::impl_attempt_store!(HiqliteAuthStore);

struct AttemptPayload(String);
impl From<&mut Row<'_>> for AttemptPayload {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("payload"))
    }
}

#[async_trait]
impl attempts::Backend for HiqliteAuthStore {
    fn attempt_outage_fence(&self) -> attempt_schema::OutageFence {
        attempt_schema::OutageFence::Replicated
    }
    async fn attempt_layout(&self) -> Result<attempt_schema::Layout, StoreError> {
        Ok(match session_layout(self, true).await? {
            SessionLayout::Legacy => attempt_schema::Layout::Legacy,
            SessionLayout::Principal => attempt_schema::Layout::Principal,
        })
    }

    async fn attempt_read(&self, sql: String) -> Result<Vec<String>, StoreError> {
        // SessionClient proves the recognized layout and performs a leader
        // barrier; the SQL itself includes exact adjunct shape/data admission.
        Ok(self
            .session_client()
            // authority: read the exact durable attempt through the recognized session layout.
            .query_consistent_map::<AttemptPayload, _>("adaptive_attempt_read", sql, params!())
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect())
    }

    async fn attempt_transaction(
        &self,
        statements: attempts::Statements,
    ) -> Result<(), StoreError> {
        let statements = statements
            .into_iter()
            .map(|(sql, values)| (sql, source_params(values)))
            .collect::<Vec<_>>();
        let expected = statements.len();
        let result = self
            .session_client()
            .txn("adaptive_attempt_transaction", statements)
            .await?;
        if result.len() != expected {
            return Err(StoreError::Database(
                "incomplete adaptive transaction acknowledgement".into(),
            ));
        }
        for count in result {
            count.map_err(database_error)?;
        }
        Ok(())
    }

    async fn attempt_activate(
        &self,
        plan: &attempts::AdoptionPlan,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        activate_with_authority(
            "adopt_adaptive_winner",
            self,
            &plan.input.activation,
            None,
            None,
            None,
            Some(plan),
        )
        .await
    }
}

struct QualityIntervalRow {
    json: String,
}
impl From<&mut Row<'_>> for QualityIntervalRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            json: row.get("interval_json"),
        }
    }
}

struct QualityLedgerRow {
    owner: String,
    epoch: i64,
    revision: i64,
    json: String,
    updated: i64,
}
impl From<&mut Row<'_>> for QualityLedgerRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            owner: row.get("owner_node_id"),
            epoch: row.get("owner_epoch"),
            revision: row.get("revision"),
            json: row.get("ledger_json"),
            updated: row.get("updated_at_ms"),
        }
    }
}

#[cfg(feature = "hiqlite-contract-tests")]
type ActivationPointerReadPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(feature = "hiqlite-contract-tests")]
type RejoinLedgerReadPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(feature = "hiqlite-contract-tests")]
type RejoinProposalPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

#[cfg(feature = "hiqlite-contract-tests")]
type PreparationCommitLedgerReadPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Contract-only seam which freezes one activation after its optimistic
/// pointer read and before its replicated transaction is submitted. It lets
/// the three-voter contract deterministically order activation+renewal inside
/// that otherwise unobservable TOCTOU window.
#[cfg(feature = "hiqlite-contract-tests")]
static ACTIVATION_POINTER_READ_PAUSE: std::sync::LazyLock<
    std::sync::Mutex<Option<ActivationPointerReadPause>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Contract-only seam for ordering a competing abort after rejoin's
/// optimistic ledger read but before its Raft proposal.
#[cfg(feature = "hiqlite-contract-tests")]
static REJOIN_LEDGER_READ_PAUSE: std::sync::LazyLock<
    std::sync::Mutex<Option<RejoinLedgerReadPause>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Contract-only seam for advancing the replacement after rejoin's Raft
/// proposal commits but before its durable projection is read back.
#[cfg(feature = "hiqlite-contract-tests")]
static REJOIN_PROPOSAL_PAUSE: std::sync::LazyLock<std::sync::Mutex<Option<RejoinProposalPause>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Contract-only seam for ordering an exact competing commit after this caller
/// observed the preparation ledger but before its Raft proposal is submitted.
#[cfg(feature = "hiqlite-contract-tests")]
static PREPARATION_COMMIT_LEDGER_READ_PAUSE: std::sync::LazyLock<
    std::sync::Mutex<Option<PreparationCommitLedgerReadPause>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

/// Test seam: the Source activation of these request IDs commits, and its
/// answer is then replaced by the production consensus timeout, exactly as a
/// lost response after a leader stall arrives. One-shot per request ID.
#[cfg(any(feature = "hiqlite-contract-tests", feature = "fixtures"))]
static SOURCE_ACTIVATION_ANSWER_LOST: std::sync::Mutex<std::collections::BTreeSet<String>> =
    std::sync::Mutex::new(std::collections::BTreeSet::new());

#[cfg(any(feature = "hiqlite-contract-tests", feature = "fixtures"))]
impl HiqliteAuthStore {
    /// Lose the answer of this request's next committed Source activation.
    #[doc(hidden)]
    pub fn validation_lose_source_activation_answer(request_id: &str) {
        assert!(
            SOURCE_ACTIVATION_ANSWER_LOST
                .lock()
                .expect("Source activation answer seam")
                .insert(request_id.to_owned()),
            "a Source activation answer loss is already armed for this request"
        );
    }

    /// Whether this request's armed answer loss has not happened yet.
    #[doc(hidden)]
    pub fn validation_source_activation_answer_loss_pending(request_id: &str) -> bool {
        SOURCE_ACTIVATION_ANSWER_LOST
            .lock()
            .expect("Source activation answer seam")
            .contains(request_id)
    }
}

#[cfg(any(feature = "hiqlite-contract-tests", feature = "fixtures"))]
fn source_activation_answer_lost(activation: &MediaSessionActivation) -> bool {
    activation.request_id.as_deref().is_some_and(|request| {
        SOURCE_ACTIVATION_ANSWER_LOST
            .lock()
            .expect("Source activation answer seam")
            .remove(request)
    })
}

#[cfg(feature = "hiqlite-contract-tests")]
impl HiqliteAuthStore {
    pub fn validation_pause_next_activation_after_pointer_read() -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_sender, reached_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let mut pause = ACTIVATION_POINTER_READ_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            pause.is_none(),
            "activation pointer-read pause already armed"
        );
        *pause = Some((reached_sender, release_receiver));
        (reached_receiver, release_sender)
    }

    pub fn validation_pause_next_rejoin_after_ledger_read() -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_sender, reached_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let mut pause = REJOIN_LEDGER_READ_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(pause.is_none(), "rejoin ledger-read pause already armed");
        *pause = Some((reached_sender, release_receiver));
        (reached_receiver, release_sender)
    }

    pub fn validation_pause_next_rejoin_after_proposal() -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_sender, reached_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let mut pause = REJOIN_PROPOSAL_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(pause.is_none(), "rejoin proposal pause already armed");
        *pause = Some((reached_sender, release_receiver));
        (reached_receiver, release_sender)
    }

    pub fn validation_pause_next_preparation_commit_after_ledger_read() -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_sender, reached_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        let mut pause = PREPARATION_COMMIT_LEDGER_READ_PAUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            pause.is_none(),
            "preparation commit ledger-read pause already armed"
        );
        *pause = Some((reached_sender, release_receiver));
        (reached_receiver, release_sender)
    }
}

#[cfg(feature = "fixtures")]
struct SourceRenewalPause {
    reached: tokio::sync::oneshot::Sender<i64>,
    propose: tokio::sync::oneshot::Receiver<()>,
    refused: tokio::sync::oneshot::Sender<()>,
}

#[cfg(feature = "fixtures")]
static SOURCE_RENEWAL_PAUSES: std::sync::Mutex<
    std::collections::BTreeMap<uuid::Uuid, SourceRenewalPause>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(feature = "fixtures")]
tokio::task_local! {
    static SOURCE_RESOURCE_RENEWAL: ();
}

#[cfg(feature = "fixtures")]
impl HiqliteAuthStore {
    /// Allow a resource request to consume its own one-shot renewal pause.
    #[doc(hidden)]
    pub async fn validation_scope_resource_renewal<T>(
        renewal: impl std::future::Future<Output = T>,
    ) -> T {
        SOURCE_RESOURCE_RENEWAL.scope((), renewal).await
    }

    /// Order a real competing write after this incarnation's SQL guard was
    /// bound, then observe whether the guarded renewal refused.
    #[doc(hidden)]
    pub fn validation_pause_source_renewal(
        incarnation: uuid::Uuid,
    ) -> (
        tokio::sync::oneshot::Receiver<i64>,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let (reached, bound) = tokio::sync::oneshot::channel();
        let (release, propose) = tokio::sync::oneshot::channel();
        let (refused, refusal) = tokio::sync::oneshot::channel();
        assert!(SOURCE_RENEWAL_PAUSES
            .lock()
            .expect("Source renewal fixtures")
            .insert(
                incarnation,
                SourceRenewalPause {
                    reached,
                    propose,
                    refused,
                },
            )
            .is_none());
        (bound, release, refusal)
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

pub(super) const MEDIA_SESSION_REQUESTS_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_session_requests (
    user_id             INTEGER NOT NULL,
    request_id          TEXT NOT NULL CHECK (length(request_id) BETWEEN 1 AND 128),
    request_fingerprint TEXT NOT NULL,
    playback_id         TEXT NOT NULL CHECK (length(playback_id) BETWEEN 1 AND 128),
    state               TEXT NOT NULL CHECK (state IN ('starting', 'resolved', 'failed')),
    claim_expires_at_ms INTEGER NOT NULL,
    incarnation_id      TEXT NOT NULL,
    owner_node_id       TEXT,
    response_json       TEXT,
    updated_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (user_id, request_id)
) STRICT";

pub(super) const MEDIA_SESSION_REQUESTS_EXPIRY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS media_session_requests_expiry
        ON media_session_requests(state, claim_expires_at_ms)";

pub(super) const MEDIA_PLAYBACK_POINTERS_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_playback_pointers (
    user_id                INTEGER NOT NULL,
    playback_id            TEXT NOT NULL CHECK (length(playback_id) BETWEEN 1 AND 128),
    current_incarnation_id TEXT NOT NULL UNIQUE,
    updated_at_ms          INTEGER NOT NULL,
    -- The ask this pointer was written against. Nullable, and the null means
    -- the playback had no recorded ask -- see the fence triggers, which read a
    -- null on a playback that *does* have one as a writer from before this
    -- column. A fresh install declares it here; an upgrade adds it by `ALTER`,
    -- and the two have to end in the same shape.
    desired_revision       INTEGER,
    PRIMARY KEY (user_id, playback_id)
) STRICT";

pub(super) const MEDIA_SESSIONS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS media_sessions (
    incarnation_id                TEXT PRIMARY KEY,
    session_id                    TEXT NOT NULL UNIQUE,
    user_id                       INTEGER NOT NULL,
    playback_id                   TEXT NOT NULL,
    request_fingerprint           TEXT NOT NULL,
    owner_node_id                 TEXT NOT NULL,
    owner_epoch                   INTEGER NOT NULL CHECK (owner_epoch > 0),
    lease_expires_at_ms           INTEGER NOT NULL,
    state                         TEXT NOT NULL CHECK (state IN ('starting', 'active', 'ended')),
    terminal_reason               TEXT CHECK (terminal_reason IN
                                      ('deleted', 'superseded', 'admin_stop', 'revoked', 'replaced')),
    publication_ready_at_ms       INTEGER NOT NULL DEFAULT 0 CHECK (publication_ready_at_ms >= 0),
    recipe_json                   TEXT NOT NULL,
    response_json                 TEXT NOT NULL,
    produced_playable_through_ms  INTEGER NOT NULL DEFAULT 0,
    fetched_through_ms            INTEGER NOT NULL DEFAULT 0,
    media_origin_ms               INTEGER NOT NULL DEFAULT 0,
    media_sequence                INTEGER NOT NULL DEFAULT 0,
    discontinuity_sequence        INTEGER NOT NULL DEFAULT 0,
    updated_at_ms                 INTEGER NOT NULL,
    recovery_epoch                TEXT NOT NULL DEFAULT '',
    -- When a predecessor being drained on purpose stops being kept. Null means
    -- not draining, which is what every session starts as. A fresh cluster
    -- declares it here; an upgrade adds it by `ALTER`, and the migration has
    -- to ask which of the two it is looking at before it tries.
    drain_deadline_ms             INTEGER
) STRICT";

/// Exact v10 shape used only by the v9 -> v10 migration. Later additive
/// migrations own the terminal-cause and publication-fence columns; using the
/// fresh schema here would make those later ALTERs fail on direct v9 upgrades.
pub(super) const MEDIA_SESSIONS_V10_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS media_sessions (
    incarnation_id                TEXT PRIMARY KEY,
    session_id                    TEXT NOT NULL UNIQUE,
    user_id                       INTEGER NOT NULL,
    playback_id                   TEXT NOT NULL,
    request_fingerprint           TEXT NOT NULL,
    owner_node_id                 TEXT NOT NULL,
    owner_epoch                   INTEGER NOT NULL CHECK (owner_epoch > 0),
    lease_expires_at_ms           INTEGER NOT NULL,
    state                         TEXT NOT NULL CHECK (state IN ('starting', 'active', 'ended')),
    recipe_json                   TEXT NOT NULL,
    response_json                 TEXT NOT NULL,
    produced_playable_through_ms  INTEGER NOT NULL DEFAULT 0,
    fetched_through_ms            INTEGER NOT NULL DEFAULT 0,
    media_origin_ms               INTEGER NOT NULL DEFAULT 0,
    media_sequence                INTEGER NOT NULL DEFAULT 0,
    discontinuity_sequence        INTEGER NOT NULL DEFAULT 0,
    updated_at_ms                 INTEGER NOT NULL
) STRICT";

pub(super) const MEDIA_SESSIONS_OWNER_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS media_sessions_owner
        ON media_sessions(owner_node_id, state, lease_expires_at_ms)";
pub(super) const MEDIA_SESSIONS_USER_INDEX: &str = "CREATE INDEX IF NOT EXISTS media_sessions_user
        ON media_sessions(user_id, state, lease_expires_at_ms)";
pub(super) const MEDIA_SESSIONS_EXPIRY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS media_sessions_expiry
        ON media_sessions(state, lease_expires_at_ms, incarnation_id)";
pub(super) const MEDIA_SESSIONS_RETENTION_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS media_sessions_retention
        ON media_sessions(state, updated_at_ms, incarnation_id)";

pub(super) const MEDIA_SESSION_TERMINAL_ACKS_SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS media_session_terminal_acks (
    incarnation_id     TEXT NOT NULL UNIQUE,
    session_id         TEXT PRIMARY KEY,
    owner_node_id      TEXT NOT NULL,
    owner_epoch        INTEGER NOT NULL CHECK (owner_epoch > 0),
    client_instance_id TEXT NOT NULL,
    sequence           INTEGER NOT NULL CHECK (sequence > 0),
    request_fingerprint TEXT NOT NULL,
    response_json      TEXT NOT NULL,
    expires_at_ms      INTEGER NOT NULL,
    updated_at_ms      INTEGER NOT NULL
) STRICT";

pub(super) const MEDIA_SESSION_TERMINAL_ACKS_EXPIRY_INDEX: &str =
    "CREATE INDEX IF NOT EXISTS media_session_terminal_acks_expiry
        ON media_session_terminal_acks(expires_at_ms, session_id)";

pub(super) const MEDIA_SESSION_TERMINAL_REASON_MIGRATION: &str =
    "ALTER TABLE media_sessions ADD COLUMN terminal_reason TEXT
        CHECK (terminal_reason IN
          ('deleted', 'superseded', 'admin_stop', 'revoked', 'replaced'))";

pub(super) const MEDIA_SESSION_PUBLICATION_FENCE_MIGRATION: &str =
    "ALTER TABLE media_sessions ADD COLUMN publication_ready_at_ms INTEGER NOT NULL DEFAULT 0
        CHECK (publication_ready_at_ms >= 0)";

pub(super) async fn install_schema(client: &hiqlite::Client) -> Result<(), StoreError> {
    for sql in [
        MEDIA_SESSION_REQUESTS_SCHEMA,
        MEDIA_SESSION_REQUESTS_EXPIRY_INDEX,
        MEDIA_PLAYBACK_POINTERS_SCHEMA,
        MEDIA_SESSIONS_SCHEMA,
        MEDIA_SESSIONS_OWNER_INDEX,
        MEDIA_SESSIONS_USER_INDEX,
        MEDIA_SESSIONS_EXPIRY_INDEX,
        MEDIA_SESSIONS_RETENTION_INDEX,
        super::MEDIA_SESSION_PUBLICATION_CLAIM_TRIGGER_SCHEMA,
        MEDIA_SESSION_TERMINAL_ACKS_SCHEMA,
        super::quality_cancellation::QUALITY_CANCELLATION_SCHEMA,
        super::quality_ledger::SCHEMA,
        MEDIA_SESSION_TERMINAL_ACKS_EXPIRY_INDEX,
        super::MEDIA_SESSION_PREPARATIONS_SCHEMA,
        super::MEDIA_SESSION_PRODUCER_RECOVERY_SCHEMA,
        // After the table it guards, and it guards a column the fresh table
        // above declares.
        super::MEDIA_SESSION_DRAIN_OWNERSHIP_FENCE_TRIGGER,
        super::MEDIA_PLAYBACK_DESIRED_SCHEMA,
        // Last, because both fence triggers reference the ask table above.
        super::MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_INSERT_TRIGGER,
        super::MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_UPDATE_TRIGGER,
    ] {
        validate_sql(sql)?;
        for result in timeout_store(client.batch(sql)).await? {
            result.map_err(database_error)?;
        }
    }
    Ok(())
}

const LEGACY_ROUTE_COLS: &str = "incarnation_id, session_id, user_id, playback_id,
    request_fingerprint, owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason,
    publication_ready_at_ms, recipe_json, response_json, produced_playable_through_ms, fetched_through_ms,
    media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms, recovery_epoch,
    drain_deadline_ms, ('local:' || user_id) AS owner_key,
    'local' AS principal_kind, NULL AS share_grant_id, NULL AS share_viewer_key";

const PRINCIPAL_ROUTE_COLS: &str = "incarnation_id, session_id, user_id, playback_id,
    request_fingerprint, owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason,
    publication_ready_at_ms, recipe_json, response_json, produced_playable_through_ms, fetched_through_ms,
    media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms, recovery_epoch,
    drain_deadline_ms, owner_key, principal_kind, share_grant_id, share_viewer_key";

// A runtime SQL template contains only these closed, generated fragments.
// Values from requests remain bound parameters and are never templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionLayout {
    Legacy,
    Principal,
}
impl SessionLayout {
    fn version(self) -> i64 {
        match self {
            Self::Legacy => 81,
            Self::Principal => 82,
        }
    }
    fn concrete(self) -> LocalSessionSql {
        LocalSessionSql {
            rebuilt: self == Self::Principal,
            template: false,
        }
    }
}
struct LayoutVersionRow(Result<i64, StoreError>);
impl From<&mut Row<'_>> for LayoutVersionRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.try_get("version").map_err(database_error))
    }
}
struct LayoutGuardRow(Result<i64, StoreError>);
impl From<&mut Row<'_>> for LayoutGuardRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.try_get("valid").map_err(database_error))
    }
}
async fn session_layout(
    store: &HiqliteAuthStore,
    refresh: bool,
) -> Result<SessionLayout, StoreError> {
    use std::sync::atomic::Ordering;
    let cached = store.media_session_projection.load(Ordering::Acquire);
    // The installed v82 layout is permanent. Legacy is only a dispatch hint;
    // proposals guard it and reads verify it again after buffering their result.
    if cached == 2 {
        return Ok(SessionLayout::Principal);
    }
    if cached == 1 && !refresh {
        return Ok(SessionLayout::Legacy);
    }
    let version = store
        .client()
        // authority: read the committed layout before choosing authority predicates.
        .query_consistent_map::<LayoutVersionRow, _>(
            "session_layout",
            "SELECT schema_version AS version FROM cluster_meta WHERE singleton=1",
            params!(),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| StoreError::Task("missing session layout marker".into()))?
        .0?;
    if version == 81 && cached == 1 {
        return Ok(
            if store.media_session_projection.load(Ordering::Acquire) == 2 {
                SessionLayout::Principal
            } else {
                SessionLayout::Legacy
            },
        );
    }
    let (layout, guard) = match version {
        81 => (
            SessionLayout::Legacy,
            super::sharing_source_schema::predecessor_layout_guard_for(
                attempt_schema::OutageFence::Replicated,
            ),
        ),
        82 => (
            SessionLayout::Principal,
            super::sharing_source_schema::installed_guard(),
        ),
        _ => {
            return Err(StoreError::Task(
                "unsupported session layout version".into(),
            ));
        }
    };
    let valid = store
        .client()
        // authority: prove the committed session shape before decoding authoritative rows.
        .query_consistent_map::<LayoutGuardRow, _>(
            "session_layout",
            format!("SELECT CASE WHEN ({guard}) THEN 1 ELSE 0 END AS valid"),
            params!(),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| StoreError::Task("missing session layout proof".into()))?
        .0?;
    if valid != 1 {
        // A valid legacy marker can move before its shape proof is read.
        // Recheck the marker and admit only the single monotone transition.
        if layout == SessionLayout::Legacy {
            let latest = store
                .client()
                // authority: recheck a concurrent layout transition before accepting its shape.
                .query_consistent_map::<LayoutVersionRow, _>(
                    "session_layout",
                    "SELECT schema_version AS version FROM cluster_meta WHERE singleton=1",
                    params!(),
                )
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| StoreError::Task("missing session layout marker".into()))?
                .0?;
            if latest == 82 {
                let guard = super::sharing_source_schema::installed_guard();
                let installed = store
                    .client()
                    // authority: prove the installed shape after the marker advances.
                    .query_consistent_map::<LayoutGuardRow, _>(
                        "session_layout",
                        format!("SELECT CASE WHEN ({guard}) THEN 1 ELSE 0 END AS valid"),
                        params!(),
                    )
                    .await?
                    .into_iter()
                    .next()
                    .ok_or_else(|| StoreError::Task("missing installed session proof".into()))?
                    .0?;
                if installed == 1 {
                    store
                        .media_session_projection
                        .fetch_max(2, Ordering::AcqRel);
                    return Ok(SessionLayout::Principal);
                }
            }
        }
        return Err(StoreError::Task(
            "incomplete session ownership layout".into(),
        ));
    }
    store.media_session_projection.fetch_max(
        if layout == SessionLayout::Principal {
            2
        } else {
            1
        },
        Ordering::AcqRel,
    );
    // Never let a delayed legacy proof overwrite another caller's v82 proof.
    Ok(
        if store.media_session_projection.load(Ordering::Acquire) == 2 {
            SessionLayout::Principal
        } else {
            layout
        },
    )
}

pub(super) fn resolve_session_sql(sql: &str, layout: SessionLayout) -> Result<String, StoreError> {
    let concrete = layout.concrete();
    let mut resolved = sql.to_owned();
    for (token, fragment) in [
        ("__PLURX_LOCAL_COLUMN__", concrete.column()),
        ("__PLURX_LOCAL_KEY__", concrete.key_expression()),
        ("__PLURX_LOCAL_INSERT_COLUMNS__", concrete.insert_columns()),
        ("__PLURX_LOCAL_PROJECTION__", concrete.projection()),
        (
            "__PLURX_ROUTE_PROJECTION__",
            if layout == SessionLayout::Principal {
                PRINCIPAL_ROUTE_COLS
            } else {
                LEGACY_ROUTE_COLS
            },
        ),
    ] {
        resolved = resolved.replace(token, fragment);
    }
    while let Some(start) = resolved.find("__PLURX_LOCAL_") {
        let suffix = &resolved[start + "__PLURX_LOCAL_".len()..];
        let end = suffix
            .find("__")
            .ok_or_else(|| StoreError::Task("unterminated session SQL fragment".into()))?;
        let name = &suffix[..end];
        let fragment = if let Some(table) = name.strip_prefix("LIVE_USER_") {
            if !matches!(table, "media_sessions" | "route" | "session") {
                return Err(StoreError::Task(
                    "unsupported session SQL table fragment".into(),
                ));
            }
            concrete.live_local_user(table)
        } else {
            let (kind, parameter) = name
                .rsplit_once('_')
                .ok_or_else(|| StoreError::Task("unsupported session SQL fragment".into()))?;
            let parameter: usize = parameter
                .parse()
                .map_err(|_| StoreError::Task("invalid session SQL parameter fragment".into()))?;
            if !(1..=256).contains(&parameter) {
                return Err(StoreError::Task(
                    "unsupported session SQL parameter fragment".into(),
                ));
            }
            match kind {
                "EQUALS" => concrete.equals(parameter),
                "INSERT_VALUES" => concrete.insert_values(parameter),
                "EXISTING_USER" => concrete.existing_user(parameter),
                _ => return Err(StoreError::Task("unsupported session SQL fragment".into())),
            }
        };
        let end = start + "__PLURX_LOCAL_".len() + end + 2;
        resolved.replace_range(start..end, &fragment);
    }
    if resolved.contains("__PLURX_") {
        return Err(StoreError::Task("unresolved session SQL fragment".into()));
    }
    Ok(resolved)
}

fn principal_lookup(
    principal: &crate::playback_principal::PlaybackPrincipal,
) -> Result<(String, Param), StoreError> {
    if let Some(user_id) = principal.local_user_id() {
        Ok(("__PLURX_LOCAL_EQUALS_1__".to_owned(), user_id.into()))
    } else if principal.valid_admission_shape() {
        Ok(("owner_key = $1".to_owned(), principal.owner_key().into()))
    } else {
        Err(StoreError::Task("invalid session lookup principal".into()))
    }
}

#[cfg(test)]
pub(super) fn census_principal_lookup(rebuilt: bool) -> Vec<String> {
    use crate::playback_principal::PlaybackPrincipal;
    let layout = if rebuilt {
        SessionLayout::Principal
    } else {
        SessionLayout::Legacy
    };
    [
        PlaybackPrincipal::LocalUser { user_id: 1 },
        PlaybackPrincipal::sharing(uuid::Uuid::from_u128(1), &"a".repeat(64))
            .expect("valid census principal"),
    ]
    .iter()
    .map(|principal| {
        let (template, _) = principal_lookup(principal).expect("valid lookup");
        resolve_session_sql(&template, layout).expect("resolved lookup")
    })
    .collect()
}

fn guarded_session_statements(
    templates: &[(std::borrow::Cow<'static, str>, hiqlite::Params)],
    layout: SessionLayout,
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    let mut statements = vec![(
        hiqlite::Error::SOURCE_LAYOUT_GUARD_SQL.to_owned(),
        params!(layout.version()),
    )];
    for (template, bindings) in templates {
        let mut bindings = bindings.clone();
        for binding in &mut bindings {
            match binding {
                Param::StmtOutputNamed(index, _) | Param::StmtOutputIndexed(index, _) => {
                    *index = index.checked_add(1).ok_or_else(|| {
                        StoreError::Task("session statement index overflow".into())
                    })?;
                }
                _ => {}
            }
        }
        statements.push((resolve_session_sql(template, layout)?, bindings));
    }
    Ok(statements)
}

struct SessionClient<'a> {
    store: &'a HiqliteAuthStore,
}
impl HiqliteAuthStore {
    fn session_client(&self) -> SessionClient<'_> {
        SessionClient { store: self }
    }
}
impl SessionClient<'_> {
    // authority: dispatch authoritative reads through the layout fence.
    async fn query_consistent_map<T, S>(
        &self,
        method: &'static str,
        sql: S,
        bindings: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut Row<'r>> + Send + 'static,
        S: Into<std::borrow::Cow<'static, str>>,
    {
        let template = sql.into();
        let layout = session_layout(self.store, false).await?;
        let result = self
            .store
            .client()
            // authority: read the owner state using the committed layout.
            .query_consistent_map(
                method,
                resolve_session_sql(&template, layout)?,
                bindings.clone(),
            )
            .await;
        if layout == SessionLayout::Legacy
            && session_layout(self.store, true).await? == SessionLayout::Principal
        {
            // Mapping errors and empty results are buffered too: legacy route
            // projection may have observed a Shared row after the migration.
            return self
                .store
                .client()
                // authority: reread authoritative state after the layout transition.
                .query_consistent_map(
                    method,
                    resolve_session_sql(&template, SessionLayout::Principal)?,
                    bindings,
                )
                .await;
        }
        result
    }
    async fn execute<S>(
        &self,
        method: &'static str,
        sql: S,
        bindings: hiqlite::Params,
    ) -> Result<usize, StoreError>
    where
        S: Into<std::borrow::Cow<'static, str>>,
    {
        let mut result = self.txn(method, [(sql, bindings)]).await?;
        if result.len() != 1 {
            return Err(StoreError::Task(
                "incomplete guarded session execute".into(),
            ));
        }
        result.remove(0).map_err(database_error)
    }
    async fn execute_idempotent<S>(
        &self,
        method: &'static str,
        sql: S,
        bindings: hiqlite::Params,
    ) -> Result<usize, StoreError>
    where
        S: Into<std::borrow::Cow<'static, str>>,
    {
        let template = sql.into();
        self.store
            .client()
            .source_layout_idempotent(method, || {
                self.execute(method, template.clone(), bindings.clone())
            })
            .await
    }
    async fn txn<C, Q>(
        &self,
        method: &'static str,
        statements: Q,
    ) -> Result<Vec<Result<usize, hiqlite::Error>>, StoreError>
    where
        Q: IntoIterator<Item = (C, hiqlite::Params)>,
        C: Into<std::borrow::Cow<'static, str>>,
    {
        let templates = statements
            .into_iter()
            .map(|(sql, bindings)| (sql.into(), bindings))
            .collect::<Vec<_>>();
        let layout = session_layout(self.store, false).await?;
        if let Some(result) = self.attempt(method, &templates, layout).await? {
            return Ok(result);
        }
        if layout != SessionLayout::Legacy
            || session_layout(self.store, true).await? != SessionLayout::Principal
        {
            return Err(StoreError::Task(
                "guarded session proposal refused its layout".into(),
            ));
        }
        // The vendor certificate proves the first assertion failed and an
        // explicit rollback succeeded. Nothing else authorizes regeneration.
        self.attempt(method, &templates, SessionLayout::Principal)
            .await?
            .ok_or_else(|| StoreError::Task("installed session proposal refused its layout".into()))
    }
    async fn attempt(
        &self,
        method: &'static str,
        templates: &[(std::borrow::Cow<'static, str>, hiqlite::Params)],
        layout: SessionLayout,
    ) -> Result<Option<Vec<Result<usize, hiqlite::Error>>>, StoreError> {
        let statements = guarded_session_statements(templates, layout)?;
        let Some(mut result) = self
            .store
            .client()
            .txn_source_layout_attempt(method, statements)
            .await?
        else {
            return Ok(None);
        };
        if result.len() != templates.len() + 1 || !matches!(result.first(), Some(Ok(0))) {
            return Err(StoreError::Task(
                "incomplete guarded session transaction".into(),
            ));
        }
        result.remove(0).map_err(database_error)?;
        Ok(Some(result))
    }
}

async fn route_projection(store: &HiqliteAuthStore) -> Result<&'static str, StoreError> {
    match session_layout(store, false).await? {
        SessionLayout::Legacy => Ok(LEGACY_ROUTE_COLS),
        SessionLayout::Principal => Ok(PRINCIPAL_ROUTE_COLS),
    }
}

struct RouteRow(Result<MediaSessionRoute, StoreError>);
struct CompatibilityActivationAdmission(i64);
impl From<&mut Row<'_>> for CompatibilityActivationAdmission {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("admitted"))
    }
}

impl From<&mut Row<'_>> for RouteRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(decode_route(row))
    }
}

/// One row of the gated takeover inventory: the switch pair as the same
/// statement read it, and the route, if any. The inventory LEFT JOINs the page
/// onto the one-row switch gate, so an off switch or an empty page is one row
/// whose route columns are all NULL; `has_route` says which, because a
/// replicated row hands each column out once.
struct TakeoverInventoryRow {
    enabled: Result<bool, StoreError>,
    route: Option<Result<MediaSessionRoute, StoreError>>,
}

impl From<&mut Row<'_>> for TakeoverInventoryRow {
    fn from(row: &mut Row<'_>) -> Self {
        let enabled: Result<i64, _> = row.try_get("takeover_enabled");
        let has_route: Result<i64, _> = row.try_get("has_route");
        Self {
            enabled: enabled.map(|enabled| enabled != 0).map_err(database_error),
            route: match has_route {
                Ok(0) => None,
                Ok(_) => Some(decode_route(row)),
                Err(error) => Some(Err(database_error(error))),
            },
        }
    }
}

fn decode_session_principal(
    row: &mut Row<'_>,
) -> Result<crate::playback_principal::PlaybackPrincipal, StoreError> {
    let kind: String = row.try_get("principal_kind").map_err(database_error)?;
    let user_id: Option<i64> = row.try_get("user_id").map_err(database_error)?;
    let grant: Option<String> = row.try_get("share_grant_id").map_err(database_error)?;
    let viewer: Option<String> = row.try_get("share_viewer_key").map_err(database_error)?;
    let owner_key: String = row.try_get("owner_key").map_err(database_error)?;
    let principal = crate::playback_principal::PlaybackPrincipal::from_projection(
        &kind,
        user_id,
        grant.as_deref(),
        viewer.as_deref(),
        &owner_key,
    )
    .map_err(|_| StoreError::Task("invalid media-session owner projection".to_owned()))?;
    Ok(principal)
}

fn decode_route(row: &mut Row<'_>) -> Result<MediaSessionRoute, StoreError> {
    let principal = decode_session_principal(row)?;
    Ok(MediaSessionRoute {
        incarnation_id: row.try_get("incarnation_id").map_err(database_error)?,
        session_id: row.try_get("session_id").map_err(database_error)?,
        principal,
        playback_id: row.try_get("playback_id").map_err(database_error)?,
        request_fingerprint: row.try_get("request_fingerprint").map_err(database_error)?,
        owner_node_id: row.try_get("owner_node_id").map_err(database_error)?,
        owner_epoch: row.try_get("owner_epoch").map_err(database_error)?,
        lease_expires_at_ms: row.try_get("lease_expires_at_ms").map_err(database_error)?,
        state: row.try_get("state").map_err(database_error)?,
        terminal_reason: row.try_get("terminal_reason").map_err(database_error)?,
        publication_ready_at_ms: row
            .try_get("publication_ready_at_ms")
            .map_err(database_error)?,
        recipe_json: row.try_get("recipe_json").map_err(database_error)?,
        response_json: row.try_get("response_json").map_err(database_error)?,
        produced_playable_through_ms: row
            .try_get("produced_playable_through_ms")
            .map_err(database_error)?,
        fetched_through_ms: row.try_get("fetched_through_ms").map_err(database_error)?,
        media_origin_ms: row.try_get("media_origin_ms").map_err(database_error)?,
        media_sequence: row.try_get("media_sequence").map_err(database_error)?,
        discontinuity_sequence: row
            .try_get("discontinuity_sequence")
            .map_err(database_error)?,
        updated_at_ms: row.try_get("updated_at_ms").map_err(database_error)?,
        recovery_epoch: row.try_get("recovery_epoch").map_err(database_error)?,
        drain_deadline_ms: row.try_get("drain_deadline_ms").map_err(database_error)?,
    })
}

struct PreparationCancellationBinding(String);
impl From<&mut Row<'_>> for PreparationCancellationBinding {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("cancellation_key"))
    }
}

struct QualityCancellationRow(crate::store::QualityCancellationReceipt);
impl From<&mut Row<'_>> for QualityCancellationRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(crate::store::QualityCancellationReceipt {
            receipt_key: row.get("receipt_key"),
            generation: row.get("generation"),
            session_id: row.get("session_id"),
            owner_node_id: row.get("owner_node_id"),
            owner_epoch: row.get("owner_epoch"),
            client_instance_id: row.get("client_instance_id"),
            lifetime_id: row.get("lifetime_id"),
            recipe_revision: row.get("recipe_revision"),
            accepted_sequence: row.get("accepted_sequence"),
            state: row.get("state"),
            created_at_ms: row.get("created_at_ms"),
            updated_at_ms: row.get("updated_at_ms"),
        })
    }
}

struct CancellationSettledRow(i64);
impl From<&mut Row<'_>> for CancellationSettledRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("settled"))
    }
}

struct TerminalAckRow(MediaSessionTerminalAck);

impl From<&mut Row<'_>> for TerminalAckRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(MediaSessionTerminalAck {
            incarnation_id: row.get("incarnation_id"),
            session_id: row.get("session_id"),
            owner_node_id: row.get("owner_node_id"),
            owner_epoch: row.get("owner_epoch"),
            client_instance_id: row.get("client_instance_id"),
            sequence: row.get("sequence"),
            request_fingerprint: row.get("request_fingerprint"),
            response_json: row.get("response_json"),
            expires_at_ms: row.get("expires_at_ms"),
            updated_at_ms: row.get("updated_at_ms"),
        })
    }
}

struct PointerRow(String);

struct CandidateRecoveryRecipeRow(String, bool);
impl From<&mut Row<'_>> for CandidateRecoveryRecipeRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("recipe"), row.get::<i64>("quality_step") == 1)
    }
}

impl From<&mut Row<'_>> for PointerRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("current_incarnation_id"))
    }
}

struct PointerRevisionRow(Option<i64>);

impl From<&mut Row<'_>> for PointerRevisionRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(row.get("desired_revision"))
    }
}

struct PrincipalDesiredRow(Result<crate::domain::DesiredOwnership, StoreError>);
impl From<&mut Row<'_>> for PrincipalDesiredRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self((|| {
            let principal = decode_session_principal(row)?;
            Ok(crate::domain::DesiredOwnership {
                principal,
                playback_id: row.try_get("playback_id").map_err(database_error)?,
                revision: row.try_get("revision").map_err(database_error)?,
                digest: row.try_get("digest").map_err(database_error)?,
                canonical_form: row.try_get("canonical_form").map_err(database_error)?,
                updated_at_ms: row.try_get("updated_at_ms").map_err(database_error)?,
            })
        })())
    }
}

/// The bounds the table's own CHECK constraints enforce.
///
/// Deliberately identical to the SQLite backend's: the two have to refuse the
/// same inputs, or a replicated import disagrees with the node it imported
/// from and the disagreement only surfaces as a constraint violation during a
/// restore.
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

async fn desired_row(
    method: &'static str,
    store: &HiqliteAuthStore,
    user_id: i64,
    playback_id: &str,
) -> Result<Option<crate::domain::DesiredOwnership>, StoreError> {
    let layout = LocalSessionSql::load(store).await?;
    let sql = format!(
        "SELECT {}, playback_id, revision, digest, canonical_form, updated_at_ms
          FROM media_playback_desired WHERE {} AND playback_id = $2",
        layout.projection(),
        layout.equals(1)
    );
    validate_sql(&sql)?;
    store
        .session_client()
        // authority: current desired revision fences playback preparation against competing asks.
        .query_consistent_map::<PrincipalDesiredRow, _>(method, sql, params!(user_id, playback_id))
        .await?
        .into_iter()
        .next()
        .map(|row| row.0)
        .transpose()
}

struct StagedRow(Result<crate::domain::MediaSessionStagedGeneration, StoreError>);

impl From<&mut Row<'_>> for StagedRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self((|| {
            Ok(crate::domain::MediaSessionStagedGeneration {
                principal: decode_session_principal(row)?,
                playback_id: row.try_get("playback_id").map_err(database_error)?,
                staged_incarnation_id: row
                    .try_get("staged_incarnation_id")
                    .map_err(database_error)?,
                expected_predecessor_incarnation_id: row
                    .try_get("expected_predecessor_incarnation_id")
                    .map_err(database_error)?,
                deadline_ms: row.try_get("deadline_ms").map_err(database_error)?,
                created_at_ms: row.try_get("created_at_ms").map_err(database_error)?,
                updated_at_ms: row.try_get("updated_at_ms").map_err(database_error)?,
            })
        })())
    }
}

const STAGED_COLS: &str = "playback_id, staged_incarnation_id,
    expected_predecessor_incarnation_id, deadline_ms, created_at_ms, updated_at_ms";

/// Is this commit an exact replay?
///
/// The pointer is the discriminator: if it names the incarnation the caller
/// asked about, this commit already happened and its outcome is the truthful
/// answer. `predecessor` is `None` because the retirement it reports belongs
/// to the transaction that actually ran.
async fn commit_replay(
    method: &'static str,
    store: &HiqliteAuthStore,
    user_id: i64,
    playback_id: &str,
    staged_incarnation_id: &str,
    expected_receipt: Option<&MediaSessionTerminalAck>,
) -> Result<Option<crate::domain::MediaSessionPreparationCommit>, StoreError> {
    let layout = LocalSessionSql::load(store).await?;
    let pointer = store
        .session_client()
        .query_consistent_map::<PointerRow, _>(
            method,
            format!(
                "SELECT current_incarnation_id FROM media_playback_pointers
              WHERE {} AND playback_id = $2",
                layout.equals(1)
            ),
            params!(user_id, playback_id),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0);
    if pointer.as_deref() != Some(staged_incarnation_id) {
        return Ok(None);
    }
    let control_receipt = if let Some(expected) = expected_receipt {
        let stored = store
            .session_client()
            .query_consistent_map::<TerminalAckRow, _>(
                method,
                "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                        client_instance_id, sequence, request_fingerprint, response_json,
                        expires_at_ms, updated_at_ms
                   FROM media_session_terminal_acks WHERE session_id = $1",
                params!(expected.session_id.clone()),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0);
        if stored.as_ref() != Some(expected) {
            return Ok(None);
        }
        stored
    } else {
        None
    };
    Ok(
        route_by(method, store, "incarnation_id", staged_incarnation_id)
            .await?
            .filter(|route| {
                route.principal
                    == crate::playback_principal::PlaybackPrincipal::LocalUser { user_id }
            })
            .map(|route| crate::domain::MediaSessionPreparationCommit {
                route,
                predecessor: None,
                control_receipt,
            }),
    )
}

/// Classify a replicated commit proposal whose pointer CAS did not emit a
/// row. An exact committed pointer wins first. Every other loss releases this
/// caller's still-staged successor with the same predecessor owner fence used
/// by an explicit abort; a takeover therefore retains the old owner's ledger,
/// while an expired preparation or moved pointer cannot strand the slot.
async fn classify_preparation_commit_cas_loss(
    method: &'static str,
    store: &HiqliteAuthStore,
    user_id: i64,
    playback_id: &str,
    request: &MediaSessionPreparationCommitRequest,
) -> Result<Option<crate::domain::MediaSessionPreparationCommit>, StoreError> {
    if let Some(replay) = commit_replay(
        method,
        store,
        user_id,
        playback_id,
        &request.staged_incarnation_id,
        request.control_receipt.as_ref(),
    )
    .await?
    {
        return Ok(Some(replay));
    }
    store
        .abort_media_session_preparation(
            &crate::playback_principal::PlaybackPrincipal::LocalUser { user_id },
            playback_id,
            &MediaSessionPreparationAbortRequest {
                staged_incarnation_id: request.staged_incarnation_id.clone(),
                expected_predecessor_owner_node_id: request
                    .expected_predecessor_owner_node_id
                    .clone(),
                expected_predecessor_owner_epoch: request.expected_predecessor_owner_epoch,
                now_ms: request.now_ms,
            },
        )
        .await?;
    Ok(None)
}

async fn staged_row(
    method: &'static str,
    store: &HiqliteAuthStore,
    principal: &crate::playback_principal::PlaybackPrincipal,
    playback_id: &str,
) -> Result<Option<crate::domain::MediaSessionStagedGeneration>, StoreError> {
    let layout = LocalSessionSql::load(store).await?;
    let (owner, binding) = principal_lookup(principal)?;
    let bindings = params!(binding, playback_id);
    let sql = format!(
        "SELECT {}, {STAGED_COLS} FROM media_session_preparations
          WHERE {owner} AND playback_id = $2",
        layout.projection()
    );
    validate_sql(&sql)?;
    let result = store
        .session_client()
        // authority: current staged owner is required before publishing a preparation response.
        .query_consistent_map::<StagedRow, _>(method, sql, bindings)
        .await?
        .into_iter()
        .next()
        .map(|row| row.0)
        .transpose()?;
    if result
        .as_ref()
        .is_some_and(|row| &row.principal != principal)
    {
        return Err(StoreError::Task(
            "staged owner does not match requested principal".into(),
        ));
    }
    Ok(result)
}

/// Classify an expected rejected or empty rejoin attempt from durable state.
///
/// A missing guarded DELETE means another proposal won after the optimistic
/// read. A deliberate assertion failure means this proposal deleted the old
/// ledger but could not stage the replacement, so Hiqlite restored it. Reads
/// after either rollback (or an all-zero proposal) distinguish exact replay,
/// retained ownership, and a genuinely lost named row without trusting a
/// caller-supplied timestamp.
async fn classify_rejoin_after_attempt(
    method: &'static str,
    store: &HiqliteAuthStore,
    staged_incarnation_id: &str,
    preparation: &crate::domain::MediaSessionPreparation,
) -> Result<Option<MediaSessionRoute>, StoreError> {
    let staged = staged_row(
        method,
        store,
        &preparation.principal,
        &preparation.playback_id,
    )
    .await?;
    if staged.as_ref().is_some_and(|staged| {
        staged.staged_incarnation_id == preparation.incarnation_id
            && staged.expected_predecessor_incarnation_id
                == preparation.expected_predecessor_incarnation_id
    }) {
        return Ok(
            route_by(method, store, "incarnation_id", &preparation.incarnation_id)
                .await?
                .filter(|route| preparation_route_matches(route, preparation)),
        );
    }
    if staged
        .as_ref()
        .is_some_and(|staged| staged.staged_incarnation_id == staged_incarnation_id)
    {
        return Err(StoreError::Task(
            "media-session rejoin replacement is no longer admissible".to_owned(),
        ));
    }
    Ok(None)
}

fn prepare_statements(
    preparation: &crate::domain::MediaSessionPreparation,
    layout: LocalSessionSql,
) -> Result<Vec<(String, hiqlite::Params)>, StoreError> {
    let owner_1 = layout.equals(1);
    let owner_3 = layout.equals(3);
    let owner_5 = layout.equals(5);
    let extra_columns = layout.insert_columns();
    let extra_values_1 = layout.insert_values(1);
    let extra_values_3 = layout.insert_values(3);
    let user_exists_1 = layout.existing_user(1);
    let user_exists_3 = layout.existing_user(3);
    let user_exists_5 = layout.existing_user(5);
    let prepare_lease_resource = format!("session:{}", preparation.incarnation_id);
    let removed_owner_key = removed_job_owner_key(&preparation.owner_node_id);
    // Zero is "no expectation", and it can never collide with a real one:
    // `media_playback_desired.revision` is CHECK (revision > 0). Carrying a
    // sentinel rather than a NULL keeps the predicate readable — a comparison
    // against NULL is neither true nor false, and a reviewer should not have
    // to reason about three-valued logic to see that an absent ask admits.
    //
    // The predicate itself is deliberately `NOT EXISTS (... revision != $n)`
    // rather than `EXISTS (... revision = $n)`. Those differ exactly where the
    // row is missing, and missing must admit: a playback that predates this
    // schema, or one whose viewer has never sent an intent-changing request,
    // has no ask to disagree with. An upgraded node that fenced every session
    // older than itself would be a worse failure than the one this closes.
    let expected_desired_revision = preparation.expected_desired_revision.unwrap_or(0);
    Ok(vec![
        (
            // Every statement carries the same fixed preconditions. A
            // replicated transaction cannot branch between statements, so a
            // partial lease/session/ledger preparation must be impossible.
            format!(
                "INSERT INTO job_leases
                (resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms)
             SELECT $1, $2, 1, 1, $3, $4
              WHERE EXISTS (SELECT 1 FROM media_playback_pointers
                  WHERE {owner_5} AND playback_id = $6
                    AND current_incarnation_id = $7)
                AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_5} AND playback_id = $6)
                AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE staged_incarnation_id = $8)
                AND NOT EXISTS (SELECT 1 FROM media_sessions WHERE incarnation_id = $8)
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner_5} AND state IN ('starting', 'active')
                        AND lease_expires_at_ms > $4 AND incarnation_id != $8) < $9
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner_5} AND incarnation_id != $8) < $10
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE owner_node_id = $2 AND state = 'active'
                        AND lease_expires_at_ms > $4 AND incarnation_id != $8) < $11
                AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $12)
                AND EXISTS (SELECT 1 FROM media_sessions
                  WHERE incarnation_id = $7 AND owner_node_id = $13
                    AND owner_epoch = $14 AND state = 'active' AND {owner_5})
                AND ($15 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                  WHERE {owner_5} AND playback_id = $6 AND revision != $15))
                {user_exists_5}
                AND NOT EXISTS (SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = $16)
                AND NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE staged_incarnation_id = $8 AND cancellation_key != $16)
                AND ($16 = '' OR NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE cancellation_key = $16 AND staged_incarnation_id != $8))
             ON CONFLICT(resource) DO UPDATE SET
                expires_at_ms = excluded.expires_at_ms,
                revision = job_leases.revision + 1,
                updated_at_ms = excluded.updated_at_ms
              WHERE job_leases.owner_node_id = excluded.owner_node_id
                AND job_leases.fence = 1 AND job_leases.expires_at_ms > $4
                AND job_leases.revision < 9223372036854775807
             RETURNING resource, owner_node_id, fence, revision, expires_at_ms"
            ),
            params!(
                prepare_lease_resource.as_str(),
                preparation.owner_node_id.as_str(),
                preparation.deadline_ms,
                preparation.now_ms,
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id.as_str(),
                preparation.expected_predecessor_incarnation_id.as_str(),
                preparation.incarnation_id.as_str(),
                MAX_CURRENT_PER_USER,
                MAX_SESSION_ROWS_PER_USER,
                MAX_OWNED,
                removed_owner_key.as_str(),
                preparation.expected_predecessor_owner_node_id.as_str(),
                preparation.expected_predecessor_owner_epoch,
                expected_desired_revision,
                preparation.quality_cancellation_key.as_deref().unwrap_or("")
            ),
        ),
        (
            format!(
                "INSERT INTO media_sessions
                (incarnation_id, session_id, user_id, playback_id, request_fingerprint,
                 owner_node_id, owner_epoch, lease_expires_at_ms, state, recipe_json,
                 response_json, produced_playable_through_ms, fetched_through_ms,
                 media_origin_ms, media_sequence, discontinuity_sequence,
                 publication_ready_at_ms, updated_at_ms, recovery_epoch{extra_columns})
             -- The staged successor inherits its predecessor's epoch, read
             -- from the predecessor's own row rather than passed in: a
             -- successor continues one playback, so minting here would grant a
             -- second automatic recovery to a playback that already spent its
             -- one. The predecessor placeholder is reused here rather than
             -- added, because hiqlite refuses a statement whose placeholders
             -- first appear out of order -- and a comment is text like any
             -- other, so one must not name a placeholder either.
             SELECT $1, $2, $3, $4, $5, $6, 1, $7, 'active', $8, $9, 0, 0, $10, 0, 0, $11, $12,
                    COALESCE((SELECT recovery_epoch FROM media_sessions
                               WHERE incarnation_id = $13), ''){extra_values_3}
              WHERE EXISTS (SELECT 1 FROM job_leases
                  WHERE resource = 'session:' || $1 AND owner_node_id = $6
                    AND fence = 1 AND expires_at_ms = $7 AND expires_at_ms > $12)
                AND EXISTS (SELECT 1 FROM media_playback_pointers
                  WHERE {owner_3} AND playback_id = $4
                    AND current_incarnation_id = $13)
                AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_3} AND playback_id = $4)
                AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE staged_incarnation_id = $1)
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner_3} AND state IN ('starting', 'active')
                        AND lease_expires_at_ms > $12 AND incarnation_id != $1) < $14
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner_3} AND incarnation_id != $1) < $15
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE owner_node_id = $6 AND state = 'active'
                        AND lease_expires_at_ms > $12 AND incarnation_id != $1) < $16
                AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $17)
                AND EXISTS (SELECT 1 FROM media_sessions
                  WHERE incarnation_id = $13 AND owner_node_id = $18
                    AND owner_epoch = $19 AND state = 'active' AND {owner_3})
                AND ($20 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                  WHERE {owner_3} AND playback_id = $4 AND revision != $20))
                {user_exists_3}
                AND NOT EXISTS (SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = $21)
                AND NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE staged_incarnation_id = $1 AND cancellation_key != $21)
                AND ($21 = '' OR NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE cancellation_key = $21 AND staged_incarnation_id != $1))
             RETURNING incarnation_id, session_id, user_id, playback_id, owner_node_id"
            ),
            params!(
                preparation.incarnation_id.as_str(),
                preparation.session_id.as_str(),
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id.as_str(),
                preparation.request_fingerprint.as_str(),
                preparation.owner_node_id.as_str(),
                preparation.deadline_ms,
                preparation.recipe_json.as_str(),
                preparation.response_json.as_str(),
                preparation.media_origin_ms,
                MEDIA_SESSION_PUBLICATION_BLOCKED,
                preparation.now_ms,
                preparation.expected_predecessor_incarnation_id.as_str(),
                MAX_CURRENT_PER_USER,
                MAX_SESSION_ROWS_PER_USER,
                MAX_OWNED,
                removed_owner_key.as_str(),
                preparation.expected_predecessor_owner_node_id.as_str(),
                preparation.expected_predecessor_owner_epoch,
                expected_desired_revision,
                preparation.quality_cancellation_key.as_deref().unwrap_or("")
            ),
        ),
        (
            format!(
                "INSERT INTO media_session_preparations
                (user_id, playback_id, staged_incarnation_id,
                 expected_predecessor_incarnation_id, deadline_ms,
                 created_at_ms, updated_at_ms{extra_columns})
             SELECT $1, $2, $3, $4, $5, $6, $6{extra_values_1} WHERE EXISTS (
               SELECT 1 FROM media_sessions
                WHERE incarnation_id = $3 AND session_id = $7
                  AND {owner_1} AND playback_id = $2
                  AND owner_node_id = $8 AND state = 'active'
                  AND publication_ready_at_ms = $9)
               AND EXISTS (SELECT 1 FROM media_playback_pointers pointer
                 JOIN media_sessions predecessor
                   ON predecessor.incarnation_id = pointer.current_incarnation_id
                WHERE pointer.{owner_1} AND pointer.playback_id = $2
                  AND pointer.current_incarnation_id = $4
                  AND predecessor.owner_node_id = $10
                  AND predecessor.owner_epoch = $11
                  AND predecessor.state = 'active' AND predecessor.{owner_1})
               AND ($12 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                 WHERE {owner_1} AND playback_id = $2 AND revision != $12))
               {user_exists_1}
               AND NOT EXISTS (SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = $13)
               AND NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE staged_incarnation_id = $3 AND cancellation_key != $13)
                AND ($13 = '' OR NOT EXISTS (SELECT 1 FROM quality_preparation_owners WHERE cancellation_key = $13 AND staged_incarnation_id != $3))"
            ),
            params!(
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id.as_str(),
                preparation.incarnation_id.as_str(),
                preparation.expected_predecessor_incarnation_id.as_str(),
                preparation.deadline_ms,
                preparation.now_ms,
                preparation.session_id.as_str(),
                preparation.owner_node_id.as_str(),
                MEDIA_SESSION_PUBLICATION_BLOCKED,
                preparation.expected_predecessor_owner_node_id.as_str(),
                preparation.expected_predecessor_owner_epoch,
                expected_desired_revision,
                preparation.quality_cancellation_key.as_deref().unwrap_or("")
            ),
        ),
        (
            "INSERT OR IGNORE INTO quality_preparation_owners(staged_incarnation_id, cancellation_key)
             SELECT $1, $2 WHERE EXISTS (SELECT 1 FROM media_session_preparations
                WHERE staged_incarnation_id = $1)
                AND NOT EXISTS (SELECT 1 FROM quality_cancellation_receipts WHERE receipt_key = $2)".to_owned(),
            params!(preparation.incarnation_id.as_str(), preparation.quality_cancellation_key.as_deref().unwrap_or("")),
        ),
    ])
}

fn abort_statements(
    user_id: i64,
    playback_id: &str,
    staged_incarnation_id: &str,
    expected_owner_node_id: &str,
    expected_owner_epoch: i64,
    now_ms: i64,
    layout: LocalSessionSql,
) -> Vec<(String, hiqlite::Params)> {
    let owner_column = layout.column();
    let owner_1 = layout.equals(1);
    let owner_3 = layout.equals(3);
    let owner_4 = layout.equals(4);
    let lease_resource = format!("session:{staged_incarnation_id}");
    vec![
        (
            format!("UPDATE media_sessions SET state = 'ended', terminal_reason = 'replaced',
                    lease_expires_at_ms = $1, updated_at_ms = $1
              WHERE incarnation_id = $2 AND state != 'ended' AND {owner_3}
                AND EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_3} AND playback_id = $4
                    AND staged_incarnation_id = $2)
                AND NOT EXISTS (SELECT 1 FROM media_playback_pointers pointer
                  JOIN media_session_preparations preparation
                    ON preparation.{owner_column} = pointer.{owner_column}
                   AND preparation.playback_id = pointer.playback_id
                  JOIN media_sessions predecessor
                    ON predecessor.incarnation_id = pointer.current_incarnation_id
                 WHERE preparation.{owner_3} AND preparation.playback_id = $4
                   AND preparation.staged_incarnation_id = $2
                   AND pointer.current_incarnation_id = preparation.expected_predecessor_incarnation_id
                   AND (predecessor.owner_node_id != $5 OR predecessor.owner_epoch != $6))
              RETURNING incarnation_id"),
            params!(
                now_ms,
                staged_incarnation_id,
                user_id,
                playback_id,
                expected_owner_node_id,
                expected_owner_epoch
            ),
        ),
        (
            format!("DELETE FROM cache_consumer_pins
              WHERE consumer_kind = 'media_session' AND consumer_id = $1
                AND EXISTS (SELECT 1 FROM media_sessions
                  WHERE incarnation_id = $1 AND state = 'ended' AND updated_at_ms = $2 AND {owner_3})
                AND EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_3} AND playback_id = $4
                    AND staged_incarnation_id = $1)
                AND NOT EXISTS (SELECT 1 FROM media_playback_pointers pointer
                  JOIN media_session_preparations preparation
                    ON preparation.{owner_column} = pointer.{owner_column}
                   AND preparation.playback_id = pointer.playback_id
                  JOIN media_sessions predecessor
                    ON predecessor.incarnation_id = pointer.current_incarnation_id
                 WHERE preparation.{owner_3} AND preparation.playback_id = $4
                   AND preparation.staged_incarnation_id = $1
                   AND pointer.current_incarnation_id = preparation.expected_predecessor_incarnation_id
                   AND (predecessor.owner_node_id != $5 OR predecessor.owner_epoch != $6))"),
            params!(
                staged_incarnation_id,
                now_ms,
                user_id,
                playback_id,
                expected_owner_node_id,
                expected_owner_epoch
            ),
        ),
        (
            format!("UPDATE job_leases
                SET expires_at_ms = CASE
                      WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                    revision = revision + 1, updated_at_ms = $1
              WHERE resource = $2 AND revision < 9223372036854775807
                AND EXISTS (SELECT 1 FROM media_sessions
                  WHERE incarnation_id = $3 AND state = 'ended' AND updated_at_ms = $1 AND {owner_4})
                AND EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_4} AND playback_id = $5
                    AND staged_incarnation_id = $3)
                AND NOT EXISTS (SELECT 1 FROM media_playback_pointers pointer
                  JOIN media_session_preparations preparation
                    ON preparation.{owner_column} = pointer.{owner_column}
                   AND preparation.playback_id = pointer.playback_id
                  JOIN media_sessions predecessor
                    ON predecessor.incarnation_id = pointer.current_incarnation_id
                 WHERE preparation.{owner_4} AND preparation.playback_id = $5
                   AND preparation.staged_incarnation_id = $3
                   AND pointer.current_incarnation_id = preparation.expected_predecessor_incarnation_id
                   AND (predecessor.owner_node_id != $6 OR predecessor.owner_epoch != $7))"),
            params!(
                now_ms,
                lease_resource.as_str(),
                staged_incarnation_id,
                user_id,
                playback_id,
                expected_owner_node_id,
                expected_owner_epoch
            ),
        ),
        (
            format!("DELETE FROM media_session_preparations
              WHERE {owner_1} AND playback_id = $2 AND staged_incarnation_id = $3
                AND NOT EXISTS (SELECT 1 FROM media_playback_pointers pointer
                  JOIN media_session_preparations preparation
                    ON preparation.{owner_column} = pointer.{owner_column}
                   AND preparation.playback_id = pointer.playback_id
                  JOIN media_sessions predecessor
                    ON predecessor.incarnation_id = pointer.current_incarnation_id
                 WHERE preparation.{owner_1} AND preparation.playback_id = $2
                   AND preparation.staged_incarnation_id = $3
                   AND pointer.current_incarnation_id = preparation.expected_predecessor_incarnation_id
                   AND (predecessor.owner_node_id != $4 OR predecessor.owner_epoch != $5))"),
            params!(
                user_id,
                playback_id,
                staged_incarnation_id,
                expected_owner_node_id,
                expected_owner_epoch
            ),
        ),
    ]
}

struct PendingMaintenanceRow {
    retire_sessions: bool,
}

impl From<&mut Row<'_>> for PendingMaintenanceRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            retire_sessions: row.get::<i64>("retire_sessions") != 0,
        }
    }
}

struct OwnedHintRow;

impl From<&mut Row<'_>> for OwnedHintRow {
    fn from(_: &mut Row<'_>) -> Self {
        Self
    }
}

struct OwnedLeaseRow(Result<OwnedMediaSessionLease, StoreError>);

impl From<&mut Row<'_>> for OwnedLeaseRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self((|| {
            Ok(OwnedMediaSessionLease {
                principal: decode_session_principal(row)?,
                incarnation_id: row.try_get("incarnation_id").map_err(database_error)?,
                session_id: row.try_get("session_id").map_err(database_error)?,
                owner_epoch: row.try_get("owner_epoch").map_err(database_error)?,
                lease_expires_at_ms: row.try_get("lease_expires_at_ms").map_err(database_error)?,
                drain_deadline_ms: row.try_get("drain_deadline_ms").map_err(database_error)?,
            })
        })())
    }
}

struct RequestState {
    principal: crate::playback_principal::PlaybackPrincipal,
    request_fingerprint: String,
    playback_id: String,
    state: String,
    incarnation_id: String,
    owner_node_id: Option<String>,
    claim_expires_at_ms: i64,
}

struct RequestRow(Result<RequestState, StoreError>);

impl From<&mut Row<'_>> for RequestRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(decode_request(row))
    }
}

fn decode_request(row: &mut Row<'_>) -> Result<RequestState, StoreError> {
    Ok(RequestState {
        principal: decode_session_principal(row)?,
        request_fingerprint: row.try_get("request_fingerprint").map_err(database_error)?,
        playback_id: row.try_get("playback_id").map_err(database_error)?,
        state: row.try_get("state").map_err(database_error)?,
        incarnation_id: row.try_get("incarnation_id").map_err(database_error)?,
        owner_node_id: row.try_get("owner_node_id").map_err(database_error)?,
        claim_expires_at_ms: row.try_get("claim_expires_at_ms").map_err(database_error)?,
    })
}

/// These SQL fragments are only for validated, real local users. Sharing
/// remains refused at mutation ingress until its transaction admission proof
/// is implemented. A schema shape is not grant or member-floor authority.
#[derive(Clone, Copy)]
struct LocalSessionSql {
    rebuilt: bool,
    template: bool,
}

impl LocalSessionSql {
    async fn load(store: &HiqliteAuthStore) -> Result<Self, StoreError> {
        Ok(Self {
            rebuilt: route_projection(store).await? == PRINCIPAL_ROUTE_COLS,
            template: true,
        })
    }

    fn column(self) -> &'static str {
        if self.template {
            return "__PLURX_LOCAL_COLUMN__";
        }
        if self.rebuilt {
            "owner_key"
        } else {
            "user_id"
        }
    }

    fn equals(self, parameter: usize) -> String {
        if self.template {
            return format!("__PLURX_LOCAL_EQUALS_{parameter}__");
        }
        if self.rebuilt {
            format!("owner_key = ('local:' || ${parameter})")
        } else {
            format!("user_id = ${parameter}")
        }
    }

    fn key_expression(self) -> &'static str {
        if self.template {
            return "__PLURX_LOCAL_KEY__";
        }
        if self.rebuilt {
            "owner_key"
        } else {
            "('local:' || user_id)"
        }
    }

    fn insert_columns(self) -> &'static str {
        if self.template {
            return "__PLURX_LOCAL_INSERT_COLUMNS__";
        }
        if self.rebuilt {
            ", owner_key, principal_kind, share_grant_id, share_viewer_key"
        } else {
            ""
        }
    }

    fn insert_values(self, parameter: usize) -> String {
        if self.template {
            return format!("__PLURX_LOCAL_INSERT_VALUES_{parameter}__");
        }
        if self.rebuilt {
            format!(", ('local:' || ${parameter}), 'local', NULL, NULL")
        } else {
            String::new()
        }
    }

    fn existing_user(self, parameter: usize) -> String {
        if self.template {
            return format!("__PLURX_LOCAL_EXISTING_USER_{parameter}__");
        }
        if self.rebuilt {
            format!(" AND EXISTS (SELECT 1 FROM users WHERE id = ${parameter})")
        } else {
            String::new()
        }
    }

    /// Until shared admission is wired, incarnation-only writers may extend
    /// authority only for a retained Local principal with a current real user.
    fn live_local_user(self, table: &str) -> String {
        if self.template {
            return format!("__PLURX_LOCAL_LIVE_USER_{table}__");
        }
        let principal = if self.rebuilt {
            format!(
                " AND {table}.principal_kind = 'local' AND EXISTS (SELECT 1 FROM users WHERE id = {table}.user_id)"
            )
        } else {
            String::new()
        };
        format!(
            "{principal} AND COALESCE(json_extract(CASE WHEN json_valid({table}.recipe_json) THEN {table}.recipe_json ELSE '{{}}' END,'$.kind'),'') NOT IN ('remote_source','plex_source')"
        )
    }

    fn projection(self) -> &'static str {
        if self.template {
            return "__PLURX_LOCAL_PROJECTION__";
        }
        if self.rebuilt {
            "user_id, owner_key, principal_kind, share_grant_id, share_viewer_key"
        } else {
            "user_id, ('local:' || user_id) AS owner_key, 'local' AS principal_kind, NULL AS share_grant_id, NULL AS share_viewer_key"
        }
    }
}

// The SQL census evaluates both real Local layout helpers, never a neutral
// substitute for the authority predicate or inserted principal columns.
#[cfg(test)]
pub(super) fn census_local_principal_fragment(
    method: &str,
    parameter: usize,
    table: &str,
    rebuilt: bool,
) -> Option<String> {
    let layout = LocalSessionSql {
        rebuilt,
        template: false,
    };
    Some(match method {
        "column" => layout.column().to_owned(),
        "equals" => layout.equals(parameter),
        "key_expression" => layout.key_expression().to_owned(),
        "insert_columns" => layout.insert_columns().to_owned(),
        "insert_values" => layout.insert_values(parameter),
        "existing_user" => layout.existing_user(parameter),
        "live_local_user" => layout.live_local_user(table),
        "projection" => layout.projection().to_owned(),
        "user_id_value" => format!("${parameter}"),
        _ => return None,
    })
}

fn valid_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}

#[derive(Clone, Copy)]
struct ActivationSql<'a> {
    local: LocalSessionSql,
    source: Option<&'a crate::sharing_source_sessions::SourceSessionWriteAuthority>,
}
impl ActivationSql<'_> {
    fn column(self) -> &'static str {
        if self.source.is_some() {
            "owner_key"
        } else {
            self.local.column()
        }
    }
    fn equals(self, parameter: usize) -> String {
        if self.source.is_some() {
            format!("owner_key=${parameter}")
        } else {
            self.local.equals(parameter)
        }
    }
    fn insert_columns(self) -> &'static str {
        self.local.insert_columns()
    }
    fn insert_values(self, parameter: usize) -> String {
        if self.source.is_some() {
            // The bound key comes only from the typed, sealed Sharing principal.
            format!(", ${parameter}, 'sharing', substr(${parameter},7,36), substr(${parameter},44)")
        } else {
            self.local.insert_values(parameter)
        }
    }
    fn user_id_value(self, parameter: usize) -> String {
        if self.source.is_some() {
            "NULL".to_owned()
        } else {
            format!("${parameter}")
        }
    }
    fn existing_user(self, parameter: usize) -> String {
        if self.source.is_some() {
            String::new()
        } else {
            self.local.existing_user(parameter)
        }
    }
    fn principal_value(self, activation: &MediaSessionActivation) -> Result<Param, StoreError> {
        Ok(match self.source {
            Some(authority) => Param::Text(authority.assignment.binding.principal.owner_key()),
            None => Param::Integer(crate::store::local_media_principal_id(
                &activation.principal,
            )?),
        })
    }
}

fn source_statement(
    statement: super::sharing::Statement,
) -> Result<(String, hiqlite::Params), StoreError> {
    let (sql, values) = super::sharing::ordered(&statement.0, statement.1)?;
    Ok((sql, source_params(values)))
}

fn source_params(values: Vec<super::sharing::Value>) -> hiqlite::Params {
    values
        .into_iter()
        .map(|value| match value {
            super::sharing::Value::Integer(value) => Param::Integer(value),
            super::sharing::Value::Text(value) => Param::Text(value),
        })
        .collect()
}

fn ordered_source_lifecycle_statement(
    statement: (String, hiqlite::Params),
) -> Result<(String, hiqlite::Params), StoreError> {
    let values = statement
        .1
        .into_iter()
        .map(|value| match value {
            Param::Integer(value) => Ok(super::sharing::Value::Integer(value)),
            Param::Text(value) => Ok(super::sharing::Value::Text(value)),
            _ => Err(crate::sharing::invalid()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    source_statement((
        resolve_session_sql(&statement.0, SessionLayout::Principal)?,
        values,
    ))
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
        // Byte-identical to the SQLite twin, for the same reason every other
        // validator here is: two backends that refuse different inputs only
        // disagree during a restore.
        && activation
            .expected_desired_revision
            .is_none_or(|revision| revision > 0);
    valid
        .then_some(())
        .ok_or_else(|| StoreError::Task("invalid media-session activation".to_owned()))
}

/// Exact immutable identity for an activation replay. Lease, progress,
/// publication, and update coordinates are deliberately absent: those are
/// monotone durable state which a replay must return, never restore from its
/// original input.
fn validate_preparation(
    preparation: &crate::domain::MediaSessionPreparation,
) -> Result<(), StoreError> {
    let valid = preparation.quality_cancellation_key.as_ref().is_none_or(|key| valid_fingerprint(key))
        && valid_uuid(&preparation.incarnation_id)
        && valid_uuid(&preparation.session_id)
        && valid_uuid(&preparation.expected_predecessor_incarnation_id)
        // A successor staged against itself is not a successor, and the
        // pointer guard would pass for it because the pointer would name it.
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

/// Exact immutable identity for a preparation replay.
///
/// Progress and lease coordinates are deliberately absent for the same reason
/// they are absent from [`activation_route_matches`]: they are monotone
/// durable state a replay must read back, never restore from its input.
fn preparation_route_matches(
    route: &MediaSessionRoute,
    preparation: &crate::domain::MediaSessionPreparation,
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
        // The sentinel is what keeps a staged row out of takeover inventory,
        // so a replay that finds it armed is not looking at a staged row.
        && route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED
}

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

async fn route_by(
    method: &'static str,
    store: &HiqliteAuthStore,
    column: &str,
    value: &str,
) -> Result<Option<MediaSessionRoute>, StoreError> {
    let route_cols = "__PLURX_ROUTE_PROJECTION__";
    let sql = format!("SELECT {route_cols} FROM media_sessions WHERE {column} = $1");
    validate_sql(&sql)?;
    store
        .session_client()
        // authority: routing requires the current principal-owned incarnation.
        .query_consistent_map::<RouteRow, _>(method, sql, params!(value))
        .await?
        .into_iter()
        .next()
        .map(|row| row.0)
        .transpose()
}

impl HiqliteAuthStore {
    /// Whether this process has seen the installed principal session layout
    /// (`media_session_projection == 2`). The layout is permanent once
    /// installed, so a `true` never goes stale; `false` (legacy, or not yet
    /// read) sends the route view to Authority, whose read re-checks it.
    pub(super) fn media_session_layout_installed(&self) -> bool {
        self.media_session_projection
            .load(std::sync::atomic::Ordering::Acquire)
            == 2
    }

    /// Record the principal session layout as installed, for a contract that
    /// has applied the frozen principal rebuild itself (the coordinated Source
    /// installation that also advances the committed marker needs a
    /// three-voter Source cluster). Reads then dispatch on the principal
    /// layout without re-verifying it, as a node that verified it does.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_assume_installed_session_layout(&self) {
        self.media_session_projection
            .store(2, std::sync::atomic::Ordering::Release);
    }

    /// [`MediaSessionStore::media_session_route`] from this node's own
    /// replica (playback-start E1c, §4.4): the same projection as `route_by`,
    /// as a local read. For [`super::AppliedView::route`] only, which runs it
    /// under the view's rule and only once the principal layout is installed;
    /// it never dispatches on the layout itself.
    pub(super) async fn local_media_session_route(
        &self,
        session_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(session_id) {
            return Ok(None);
        }
        let sql = resolve_session_sql(
            "SELECT __PLURX_ROUTE_PROJECTION__ FROM media_sessions WHERE session_id = $1",
            SessionLayout::Principal,
        )?;
        self.client()
            .query_map::<RouteRow, _>("local_media_session_route", sql, params!(session_id))
            .await?
            .into_iter()
            .next()
            .map(|row| row.0)
            .transpose()
    }
}

async fn live_local_route(
    method: &'static str,
    store: &HiqliteAuthStore,
    incarnation_id: &str,
) -> Result<Option<MediaSessionRoute>, StoreError> {
    let route_cols = "__PLURX_ROUTE_PROJECTION__";
    let live_local = LocalSessionSql::load(store)
        .await?
        .live_local_user("media_sessions");
    store
        .session_client()
        .query_consistent_map::<RouteRow, _>(
            method,
            format!(
                "SELECT {route_cols} FROM media_sessions WHERE incarnation_id = $1 {live_local}"
            ),
            params!(incarnation_id),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0)
        .transpose()
}

/// A route and, from the same statement, the current incarnation of the
/// playback pointer it is checked against (`committed_pointer`). One
/// Authority round trip where a post-write projection used to take two; a
/// missing route is no row, whatever the pointer says.
struct RoutePointerRow(Result<MediaSessionRoute, StoreError>, Option<String>);

impl From<&mut Row<'_>> for RoutePointerRow {
    fn from(row: &mut Row<'_>) -> Self {
        let pointer = row.get("committed_pointer");
        Self(decode_route(row), pointer)
    }
}

async fn request_row(
    method: &'static str,
    store: &HiqliteAuthStore,
    user_id: i64,
    request_id: &str,
) -> Result<Option<RequestState>, StoreError> {
    let ownership = LocalSessionSql::load(store).await?;
    let owner = ownership.equals(1);
    let projection = ownership.projection();
    let result = store
        .session_client()
        .query_consistent_map::<RequestRow, _>(
            method,
            format!(
                "SELECT request_fingerprint, playback_id, state, incarnation_id, owner_node_id,
                    claim_expires_at_ms, {projection}
               FROM media_session_requests WHERE {owner} AND request_id = $2"
            ),
            params!(user_id, request_id),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0)
        .transpose()?;
    local_request_principal(user_id, result)
}

fn local_request_principal(
    user_id: i64,
    row: Option<RequestState>,
) -> Result<Option<RequestState>, StoreError> {
    let expected = crate::playback_principal::PlaybackPrincipal::LocalUser { user_id };
    if row.as_ref().is_some_and(|row| row.principal != expected) {
        return Err(StoreError::Task(
            "mismatched media-session request principal".into(),
        ));
    }
    Ok(row)
}

/// What a claim reads before it picks a path: the request row, if any, and
/// whether the playback already has a pointer or a preparation, from one
/// consistent read. A playback that has either (a reopen) can never take the
/// first-session guarded insert, whose `require_new_playback` predicate
/// refuses it, so the claim goes straight to maintenance and the ordinary
/// insert instead of paying a replicated write that matches no row. The flag
/// only chooses a path: both inserts keep their own predicates, so a pointer
/// that appears or vanishes after this read changes the cost, not the answer.
struct ClaimEntry {
    row: Option<RequestState>,
    playback_known: bool,
}

struct ClaimEntryRow(Result<ClaimEntry, StoreError>);

impl From<&mut Row<'_>> for ClaimEntryRow {
    fn from(row: &mut Row<'_>) -> Self {
        let decode = |row: &mut Row<'_>| {
            let playback_known = row
                .try_get::<i64>("playback_known")
                .map_err(database_error)?
                != 0;
            // A flag of its own: an owned row gives each column up once, so
            // probing a request column would leave `decode_request` without it.
            let recorded = row
                .try_get::<i64>("request_recorded")
                .map_err(database_error)?
                != 0;
            Ok(ClaimEntry {
                row: if recorded {
                    Some(decode_request(row)?)
                } else {
                    None
                },
                playback_known,
            })
        };
        Self(decode(row))
    }
}

async fn claim_entry(
    method: &'static str,
    store: &HiqliteAuthStore,
    user_id: i64,
    playback_id: &str,
    request_id: &str,
) -> Result<ClaimEntry, StoreError> {
    let ownership = LocalSessionSql::load(store).await?;
    let owner = ownership.equals(1);
    let projection = ownership.projection();
    // The one-row probe keeps the answer a row when no request is recorded;
    // its only column is named so no table's column resolves to it.
    let entry = store
        .session_client()
        // authority: the claim's path and its replay answer rest on the committed request row.
        .query_consistent_map::<ClaimEntryRow, _>(
            method,
            format!(
                "SELECT (EXISTS (SELECT 1 FROM media_playback_pointers
                                  WHERE {owner} AND playback_id = $2)
                      OR EXISTS (SELECT 1 FROM media_session_preparations
                                  WHERE {owner} AND playback_id = $2)) AS playback_known,
                    (media_session_requests.request_id IS NOT NULL) AS request_recorded,
                    request_fingerprint, playback_id, state, incarnation_id, owner_node_id,
                    claim_expires_at_ms, {projection}
               FROM (SELECT 1 AS claim_entry_probe) AS probe
               LEFT JOIN media_session_requests ON {owner} AND request_id = $3"
            ),
            params!(user_id, playback_id, request_id),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| StoreError::Database("claim entry read returned no row".to_owned()))?
        .0?;
    Ok(ClaimEntry {
        row: local_request_principal(user_id, entry.row)?,
        playback_known: entry.playback_known,
    })
}

/// The ask a claim records in its own transaction (D3c): the selection upsert
/// of `record_desired_selection`, with an added predicate tying it to **this
/// attempt's** claim row. The incarnation is a fresh UUID, so no earlier
/// attempt matches, and a refused, joined or overloaded claim (no row with this
/// incarnation, or one no longer `starting`) upserts nothing. A statement
/// that *errors* rolls the whole replicated transaction back (hiqlite's
/// writer), but one that matches no row is a success that leaves its sibling
/// committed, so the predicate is what keeps the ask from landing without its
/// claim. A second predicate on the conflict arm keeps an older arrival from
/// replacing a newer ask (D3 review S2).
struct FoldedSelection<'a> {
    user_id: i64,
    request_id: &'a str,
    incarnation_id: &'a str,
    playback_id: &'a str,
    write: &'a crate::domain::DesiredSelectionWrite<'a>,
    now_ms: i64,
}

impl FoldedSelection<'_> {
    async fn statement(
        &self,
        store: &HiqliteAuthStore,
    ) -> Result<(String, hiqlite::Params), StoreError> {
        let layout = LocalSessionSql::load(store).await?;
        let extra_columns = layout.insert_columns();
        let extra_values = layout.insert_values(1);
        let owner_column = layout.column();
        let owner_exists = layout.existing_user(1);
        let claim_owner = layout.equals(1);
        let sql = format!("INSERT INTO media_playback_desired
                 (user_id, playback_id, revision, digest, canonical_form, updated_at_ms{extra_columns})
             SELECT $1, $2, 1, $3, $4, $5{extra_values}
              WHERE EXISTS (SELECT 1 FROM media_session_requests
                             WHERE {claim_owner} AND request_id = $6 AND incarnation_id = $7
                               AND state = 'starting' AND claim_expires_at_ms > $8){owner_exists}
             ON CONFLICT({owner_column}, playback_id) DO UPDATE SET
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
              WHERE media_playback_desired.updated_at_ms <= excluded.updated_at_ms");
        validate_sql(&sql)?;
        Ok((
            sql,
            params!(
                self.user_id,
                self.playback_id,
                self.write.digest,
                self.write.canonical_form,
                self.write.arrived_at_ms,
                self.request_id,
                self.incarnation_id,
                self.now_ms
            ),
        ))
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_insert_request_claim(
    store: &HiqliteAuthStore,
    user_id: i64,
    request_id: &str,
    fingerprint: &str,
    playback_id: &str,
    incarnation_id: &str,
    now_ms: i64,
    claim_expires_at_ms: i64,
    selection: Option<&FoldedSelection<'_>>,
    require_new_playback: bool,
) -> Result<bool, StoreError> {
    let ownership = LocalSessionSql::load(store).await?;
    let owner = ownership.equals(1);
    let owner_column = ownership.column();
    let principal_columns = ownership.insert_columns();
    let principal_values = ownership.insert_values(1);
    let existing_user = ownership.existing_user(1);
    let insert_sql = format!(
        "INSERT INTO media_session_requests
                (user_id, request_id, request_fingerprint, playback_id, state,
                 claim_expires_at_ms, incarnation_id, owner_node_id, response_json,
                 updated_at_ms{principal_columns})
             SELECT $1, $2, $3, $4, 'starting', $5, $6, NULL, NULL, $7{principal_values}
              WHERE (SELECT COUNT(*) FROM media_session_requests
                      WHERE {owner} AND state = 'starting'
                        AND claim_expires_at_ms > $7) < $8
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner} AND state IN ('starting', 'active')
                        AND lease_expires_at_ms > $7
                        AND incarnation_id != COALESCE((
                          SELECT current_incarnation_id FROM media_playback_pointers
                           WHERE {owner} AND playback_id = $4), '')) < $9
                AND (SELECT COUNT(*) FROM media_session_requests
                      WHERE {owner}) < $10
                AND (SELECT COUNT(*) FROM media_sessions
                      WHERE {owner}) < $11
                AND ($12 = 0 OR (
                    NOT EXISTS (SELECT 1 FROM media_playback_pointers
                                WHERE {owner} AND playback_id = $4)
                    AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                                    WHERE {owner} AND playback_id = $4)))
             {existing_user}
             ON CONFLICT({owner_column}, request_id) DO NOTHING"
    );
    let insert_params = params!(
        user_id,
        request_id,
        fingerprint,
        playback_id,
        claim_expires_at_ms,
        incarnation_id,
        now_ms,
        MAX_IN_FLIGHT_PER_USER,
        MAX_CURRENT_PER_USER,
        MAX_REQUEST_ROWS_PER_USER,
        MAX_SESSION_ROWS_PER_USER,
        i64::from(require_new_playback)
    );
    let inserted = if let Some(selection) = selection {
        // One replicated transaction: the claim, then the ask under a
        // predicate tying it to this claim row (D3c).
        let counts = store
            .session_client()
            .txn(
                "claim_media_session_request",
                [
                    (insert_sql, insert_params),
                    selection.statement(store).await?,
                ],
            )
            .await?;
        let [claimed, selected] = <[_; 2]>::try_from(counts)
            .map_err(|_| StoreError::Task("incomplete folded selection transaction".into()))?;
        let claimed = claimed.map_err(database_error)?;
        // Zero rows is an older arrival that did not replace a newer ask; the
        // read-back after the claim answers with the row that stands.
        selected.map_err(database_error)?;
        claimed
    } else {
        store
            .session_client()
            .execute("claim_media_session_request", insert_sql, insert_params)
            .await?
    };
    Ok(inserted == 1)
}

#[allow(clippy::too_many_arguments)]
async fn claim_new_request(
    store: &HiqliteAuthStore,
    user_id: i64,
    request_id: &str,
    fingerprint: &str,
    playback_id: &str,
    incarnation_id: &str,
    now_ms: i64,
    claim_expires_at_ms: i64,
    selection: Option<&FoldedSelection<'_>>,
) -> Result<MediaSessionRequestClaim, StoreError> {
    if try_insert_request_claim(
        store,
        user_id,
        request_id,
        fingerprint,
        playback_id,
        incarnation_id,
        now_ms,
        claim_expires_at_ms,
        selection,
        false,
    )
    .await?
    {
        return Ok(MediaSessionRequestClaim::Acquired {
            incarnation_id: incarnation_id.to_owned(),
        });
    }
    if let Some(row) =
        request_row("claim_media_session_request", store, user_id, request_id).await?
    {
        return claim_existing_or_reacquire(
            "claim_media_session_request",
            store,
            row,
            user_id,
            request_id,
            fingerprint,
            playback_id,
            incarnation_id,
            now_ms,
            claim_expires_at_ms,
            selection,
        )
        .await;
    }
    Ok(MediaSessionRequestClaim::Overloaded)
}

async fn claim_from_row(
    method: &'static str,
    store: &HiqliteAuthStore,
    row: RequestState,
    fingerprint: &str,
    playback_id: &str,
) -> Result<MediaSessionRequestClaim, StoreError> {
    if row.request_fingerprint != fingerprint || row.playback_id != playback_id {
        return Ok(MediaSessionRequestClaim::Conflict);
    }
    if row.state == "resolved" {
        if let Some(route) = route_by(method, store, "incarnation_id", &row.incarnation_id).await? {
            if route.principal != row.principal {
                return Ok(MediaSessionRequestClaim::Conflict);
            }
            return Ok(MediaSessionRequestClaim::Resolved(Box::new(route)));
        }
    }
    if row.state == "starting" || row.state == "resolved" {
        return Ok(MediaSessionRequestClaim::InFlight {
            incarnation_id: row.incarnation_id,
            owner_node_id: row.owner_node_id,
            claim_expires_at_ms: row.claim_expires_at_ms,
        });
    }
    Ok(MediaSessionRequestClaim::Conflict)
}

#[allow(clippy::too_many_arguments)]
async fn claim_existing_or_reacquire(
    method: &'static str,
    store: &HiqliteAuthStore,
    row: RequestState,
    user_id: i64,
    request_id: &str,
    fingerprint: &str,
    playback_id: &str,
    incarnation_id: &str,
    now_ms: i64,
    claim_expires_at_ms: i64,
    selection: Option<&FoldedSelection<'_>>,
) -> Result<MediaSessionRequestClaim, StoreError> {
    if row.request_fingerprint != fingerprint || row.playback_id != playback_id {
        return Ok(MediaSessionRequestClaim::Conflict);
    }
    if row.state != "resolved"
        && attempts::root_held(store, &format!("local:{user_id}"), request_id).await?
    {
        return Ok(MediaSessionRequestClaim::InFlight {
            incarnation_id: row.incarnation_id,
            owner_node_id: row.owner_node_id,
            claim_expires_at_ms: row.claim_expires_at_ms,
        });
    }
    if row.state == "failed" || (row.state == "starting" && row.claim_expires_at_ms <= now_ms) {
        let ownership = LocalSessionSql::load(store).await?;
        let owner = ownership.equals(4);
        let existing_user = ownership.existing_user(4);
        let reacquire_sql = format!(
                    "UPDATE media_session_requests
                    SET state = 'starting', claim_expires_at_ms = $1,
                        incarnation_id = $2, owner_node_id = NULL,
                        response_json = NULL, updated_at_ms = $3
                  WHERE {owner} AND request_id = $5
                    AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id)
                            AND (state = 'failed'
                      OR (state = 'starting' AND claim_expires_at_ms <= $3))
                    AND request_fingerprint = $6 AND playback_id = $7{existing_user}
                    AND (SELECT COUNT(*) FROM media_session_requests
                          WHERE {owner} AND state = 'starting'
                            AND claim_expires_at_ms > $3) < $8
                    AND (SELECT COUNT(*) FROM media_sessions
                          WHERE {owner} AND state IN ('starting', 'active')
                            AND lease_expires_at_ms > $3
                            AND incarnation_id != COALESCE((
                              SELECT current_incarnation_id FROM media_playback_pointers
                               WHERE {owner} AND playback_id = $7), '')) < $9
                    AND (SELECT COUNT(*) FROM media_sessions
                          WHERE {owner}) < $10"
                );
        let reacquire_params = params!(
            claim_expires_at_ms,
            incarnation_id,
            now_ms,
            user_id,
            request_id,
            fingerprint,
            playback_id,
            MAX_IN_FLIGHT_PER_USER,
            MAX_CURRENT_PER_USER,
            MAX_SESSION_ROWS_PER_USER
        );
        let reacquired = if let Some(selection) = selection {
            // One replicated transaction: the re-acquisition, then the ask
            // under a predicate tying it to this re-acquisition.
            let counts = store
                .session_client()
                .txn(
                    method,
                    [
                        (reacquire_sql, reacquire_params),
                        selection.statement(store).await?,
                    ],
                )
                .await?;
            let [claimed, selected] = <[_; 2]>::try_from(counts)
                .map_err(|_| StoreError::Task("incomplete folded selection transaction".into()))?;
            let claimed = claimed.map_err(database_error)? == 1;
            selected.map_err(database_error)?;
            claimed
        } else {
            store
                .session_client()
                .execute(method, reacquire_sql, reacquire_params)
                .await?
                == 1
        };
        if reacquired {
            return Ok(MediaSessionRequestClaim::Acquired {
                incarnation_id: incarnation_id.to_owned(),
            });
        }
        return match request_row(method, store, user_id, request_id).await? {
            Some(current)
                if (current.state == "failed"
                    || (current.state == "starting" && current.claim_expires_at_ms <= now_ms))
                    && current.request_fingerprint == fingerprint
                    && current.playback_id == playback_id =>
            {
                Ok(MediaSessionRequestClaim::Overloaded)
            }
            Some(current) => claim_from_row(method, store, current, fingerprint, playback_id).await,
            None => Ok(MediaSessionRequestClaim::Overloaded),
        };
    }
    claim_from_row(method, store, row, fingerprint, playback_id).await
}

async fn activate_with_authority(
    method: &'static str,
    store: &HiqliteAuthStore,
    activation: &MediaSessionActivation,
    authority: Option<&crate::sharing_source_sessions::SourceSessionWriteAuthority>,
    receiver: Option<&crate::sharing_receiver_sessions::ReceiverSessionWriteAuthority>,
    plex: Option<&super::sharing_plex_sessions::PlexActivationStatements>,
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
    if authority.is_some() && session_layout(store, true).await? != SessionLayout::Principal {
        return Ok(None);
    }
    let local = LocalSessionSql::load(store).await?;
    let layout = ActivationSql {
        local,
        source: authority,
    };
    if authority.is_some() && !local.rebuilt {
        return Ok(None);
    }
    let principal_value = layout.principal_value(activation)?;
    let user_value_1 = layout.user_id_value(1);
    let user_value_3 = layout.user_id_value(3);
    if let Some(authority) = authority {
        let Some(guard) =
            super::sharing_source_sessions::source_activation_guard(authority, activation)?
        else {
            return Ok(None);
        };
        match super::sharing::Backend::sharing_txn(store, vec![guard]).await {
            Ok(counts) if counts.as_slice() == [0] => {}
            Ok(_) => return Err(crate::sharing::invalid()),
            Err(error) if super::sharing_source_sessions::source_write_refused(&error) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    let owner_1 = layout.equals(1);
    let owner_2 = layout.equals(2);
    let owner_3 = layout.equals(3);
    let owner_5 = layout.equals(5);
    let owner_6 = layout.equals(6);
    let owner_column = layout.column();
    let extra_columns = layout.insert_columns();
    let extra_values_1 = layout.insert_values(1);
    let extra_values_3 = layout.insert_values(3);
    let user_exists_1 = layout.existing_user(1);
    let user_exists_3 = layout.existing_user(3);
    let user_exists_6 = layout.existing_user(6);
    let current_pointer = store
        .session_client()
        .query_consistent_map::<PointerRow, _>(
            method,
            format!(
                "SELECT current_incarnation_id FROM media_playback_pointers
                  WHERE {owner_1} AND playback_id = $2"
            ),
            params!(principal_value.clone(), activation.playback_id.as_str()),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0);
    #[cfg(feature = "hiqlite-contract-tests")]
    {
        let pointer_read_pause = {
            let mut pause = ACTIVATION_POINTER_READ_PAUSE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pause.take()
        };
        if let Some((reached, release)) = pointer_read_pause {
            let _ = reached.send(());
            let _ = release.await;
        }
    }
    if current_pointer.as_deref() == Some(activation.incarnation_id.as_str()) {
        if let Some(play_id) = activation
            .request_id
            .as_deref()
            .and_then(|id| id.strip_prefix("jellyfin:"))
        {
            // authority: native replay must observe current negotiation cancellation and login revocation.
            let rows = store.session_client().query_consistent_map::<CompatibilityActivationAdmission, _>(method,
                "SELECT COUNT(*) AS admitted FROM jellyfin_plays WHERE play_id=$1 AND user_id=$2 AND playback_id=$3
                 AND ((state='pending' AND expires_at_ms>$4) OR (state='active' AND native_incarnation_id=$5))
                 AND json_extract(payload,'$.native_request_fingerprint')=$6
                 AND json_extract(payload,'$.source_origin_ms')=$7
                     AND EXISTS(SELECT 1 FROM jellyfin_login_tokens l JOIN tokens t ON t.token_hash=l.token_hash AND t.user_id=l.user_id
                       WHERE l.token_hash=jellyfin_plays.token_digest AND l.user_id=jellyfin_plays.user_id
                         AND l.device_digest=jellyfin_plays.device_digest AND l.client_family=jellyfin_plays.client_family)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.item_wire_id AND retired=0)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.file_wire_id AND retired=0)
                     AND lower(trim(COALESCE((SELECT value FROM settings WHERE key='compat.jellyfin.enabled'),''),char(9)||char(10)||char(11)||char(12)||char(13)||' ')) IN ('1','true','yes','on') AND (SELECT value FROM settings WHERE key='compat.jellyfin.generation')=json_extract(jellyfin_plays.payload,'$.switch_generation')",
                params!(play_id, activation.principal.local_user_id().unwrap_or(0), activation.playback_id.as_str(), activation.now_ms,
                    activation.incarnation_id.as_str(), activation.request_fingerprint.as_str(), activation.media_origin_ms),
            ).await?;
            if rows.first().map(|row| row.0).unwrap_or(0) != 1 {
                return Ok(None);
            }
        }

        let route = route_by(method, store, "incarnation_id", &activation.incarnation_id)
            .await?
            .filter(|route| activation_route_matches(route, activation));
        let Some(route) = route else {
            return Ok(None);
        };
        let predecessor = match activation.expected_predecessor_incarnation_id.as_deref() {
            Some(incarnation_id) => route_by(method, store, "incarnation_id", incarnation_id)
                .await?
                .filter(|route| route.principal == activation.principal),
            None => None,
        };
        if let Some(receiver) = receiver {
            let Some(guard) = super::sharing_receiver_sessions::receiver_activation_guard(
                receiver,
                activation,
                super::sharing::wall_clock_ms()?,
            )?
            else {
                return Ok(None);
            };
            let mut statements = vec![guard];
            statements.extend(
                super::sharing_receiver_sessions::receiver_activation_binding(
                    receiver, activation,
                )?,
            );
            match super::sharing::Backend::sharing_txn(store, statements).await {
                Ok(counts) if counts.as_slice() == [0, 0, 0] => {}
                Ok(_) => return Err(crate::sharing::invalid()),
                Err(error) if super::sharing_receiver_sessions::receiver_write_refused(&error) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        if let Some(plex) = plex {
            let mut statements = vec![plex.guard.clone()];
            statements.extend(plex.binding.iter().cloned());
            match super::sharing::Backend::sharing_txn(store, statements).await {
                Ok(counts) if counts.as_slice() == [0, 0, 0] => {}
                Ok(_) => return Err(crate::sharing::invalid()),
                Err(error) if super::sharing_plex_sessions::plex_write_refused(&error) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        return Ok(Some(MediaSessionActivationOutcome { route, predecessor }));
    }
    if activation.fence_predecessor
        && current_pointer.as_deref() != activation.expected_predecessor_incarnation_id.as_deref()
    {
        return Ok(None);
    }
    let request_id = activation.request_id.as_deref().unwrap_or("");
    let predecessor_incarnation = activation
        .expected_predecessor_incarnation_id
        .as_deref()
        .or(current_pointer.as_deref())
        .unwrap_or("");
    let lease_resource = format!("session:{}", activation.incarnation_id);
    let removed_owner_key = removed_job_owner_key(&activation.owner_node_id);
    let mut statements = vec![
            (
                format!("INSERT INTO job_leases
                    (resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms)
                 SELECT $1, $2, 1, 1, $3, $4
                  WHERE NOT EXISTS (SELECT 1 FROM settings WHERE key = $5)
                    AND NOT EXISTS (
                      SELECT 1 FROM media_playback_pointers
                       WHERE {owner_6} AND playback_id = $7
                         AND current_incarnation_id = $8)
                    AND NOT EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $8 AND NOT ({owner_6}))
                    {user_exists_6}
                 ON CONFLICT(resource) DO UPDATE SET
                    expires_at_ms = excluded.expires_at_ms,
                    revision = job_leases.revision + 1,
                    updated_at_ms = excluded.updated_at_ms
                 WHERE job_leases.owner_node_id = excluded.owner_node_id
                   AND job_leases.fence = 1 AND job_leases.expires_at_ms > $4
                   AND job_leases.revision < 9223372036854775807
                   AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $5)
                   AND NOT EXISTS (
                     SELECT 1 FROM media_playback_pointers
                      WHERE {owner_6} AND playback_id = $7
                        AND current_incarnation_id = $8)
                   AND NOT EXISTS (SELECT 1 FROM media_sessions
                     WHERE incarnation_id = $8 AND NOT ({owner_6})){user_exists_6}"),
                params!(
                    lease_resource.as_str(),
                    activation.owner_node_id.as_str(),
                    activation.lease_expires_at_ms,
                    activation.now_ms,
                    removed_owner_key.as_str(),
                    principal_value.clone(),
                    activation.playback_id.as_str(),
                    activation.incarnation_id.as_str()
                ),
            ),
            (
                format!("INSERT INTO media_sessions
                    (incarnation_id, session_id, user_id, playback_id, request_fingerprint,
                     owner_node_id, owner_epoch, lease_expires_at_ms, state, recipe_json,
                     response_json, produced_playable_through_ms, fetched_through_ms,
                     media_origin_ms, media_sequence, discontinuity_sequence,
                     updated_at_ms, publication_ready_at_ms, recovery_epoch{extra_columns})
                 SELECT $1, $2, {user_value_3}, $4, $5, $6, 1, $7, 'active', $8, $9,
                        0, 0, $10, 0, 0, $11, $12, $13{extra_values_3}
                  WHERE (SELECT COUNT(*) FROM media_sessions
                          WHERE {owner_3} AND state IN ('starting', 'active')
                            AND lease_expires_at_ms > $11
                            AND incarnation_id != $1
                            AND incarnation_id != COALESCE((
                              SELECT current_incarnation_id FROM media_playback_pointers
                               WHERE {owner_3} AND playback_id = $4), '')) < $14
                    AND (substr($15,1,9) != 'jellyfin:' OR EXISTS (
                      SELECT 1 FROM jellyfin_plays WHERE play_id=substr($15,10) AND user_id={user_value_3} AND playback_id=$4
                        AND ((state='pending' AND expires_at_ms>$11) OR (state='active' AND native_incarnation_id=$1))
                        AND json_extract(payload,'$.native_request_fingerprint')=$5
                        AND json_extract(payload,'$.source_origin_ms')=$10
                     AND EXISTS(SELECT 1 FROM jellyfin_login_tokens l JOIN tokens t ON t.token_hash=l.token_hash AND t.user_id=l.user_id
                       WHERE l.token_hash=jellyfin_plays.token_digest AND l.user_id=jellyfin_plays.user_id
                         AND l.device_digest=jellyfin_plays.device_digest AND l.client_family=jellyfin_plays.client_family)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.item_wire_id AND retired=0)
                     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=jellyfin_plays.file_wire_id AND retired=0)
                     AND lower(trim(COALESCE((SELECT value FROM settings WHERE key='compat.jellyfin.enabled'),''),char(9)||char(10)||char(11)||char(12)||char(13)||' ')) IN ('1','true','yes','on') AND (SELECT value FROM settings WHERE key='compat.jellyfin.generation')=json_extract(jellyfin_plays.payload,'$.switch_generation')))
                    AND ($15 = '' OR EXISTS (
                      SELECT 1 FROM media_session_requests
                       WHERE {owner_3} AND request_id = $15 AND incarnation_id = $1
                         AND request_fingerprint = $5 AND playback_id = $4
                         AND owner_node_id = $6
                         AND ((state = 'starting' AND claim_expires_at_ms > $11)
                           OR (state = 'resolved' AND response_json = $9))
                         AND (COALESCE(json_type($8, '$.library_channel'), 'null') = 'null' OR EXISTS (
                           SELECT 1 FROM library_channel_session_recipes
                            WHERE {owner_3} AND request_id = $15 AND incarnation_id = $1
                              AND recipe_json = $8))))
                    AND EXISTS (SELECT 1 FROM job_leases
                      WHERE resource = $16 AND owner_node_id = $6 AND fence = 1
                        AND expires_at_ms = $7 AND expires_at_ms > $11
                        AND updated_at_ms = $11
                        AND revision < 9223372036854775807)
                    AND (SELECT COUNT(*) FROM media_sessions
                          WHERE {owner_3} AND incarnation_id != $1) < $17
                    AND (SELECT COUNT(*) FROM media_sessions
                          WHERE owner_node_id = $6 AND state = 'active'
                            AND lease_expires_at_ms > $11
                            AND incarnation_id != $1
                            AND incarnation_id != COALESCE((
                              SELECT current_incarnation_id FROM media_playback_pointers
                               WHERE {owner_3} AND playback_id = $4), '')) < $18
                    AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $19)
                    AND ($20 = '' OR NOT EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $20 AND state = 'active'
                        AND publication_ready_at_ms != 0))
                    AND NOT EXISTS (
                      SELECT 1 FROM media_playback_pointers
                       WHERE {owner_3} AND playback_id = $4
                         AND current_incarnation_id = $1)
                    AND ($20 = '' OR EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $20 AND {owner_3} AND playback_id = $4))
                    {user_exists_3}
                 -- The epoch is written once, with the row. An idempotent
                 -- replay refreshes the lease and the response and
                 -- deliberately not this: a replay that re-minted the budget
                 -- identity would hand one playback a second automatic
                 -- recovery, which is what the ledger exists to refuse.
                 ON CONFLICT(incarnation_id) DO UPDATE SET
                    lease_expires_at_ms = excluded.lease_expires_at_ms,
                    response_json = excluded.response_json,
                    updated_at_ms = excluded.updated_at_ms
                 WHERE media_sessions.session_id = excluded.session_id
                   AND media_sessions.{owner_column} = excluded.{owner_column}
                   AND media_sessions.playback_id = excluded.playback_id
                   AND media_sessions.request_fingerprint = excluded.request_fingerprint
                   AND media_sessions.owner_node_id = excluded.owner_node_id
                   AND media_sessions.owner_epoch = 1 AND media_sessions.state = 'active'"),
                params!(
                    activation.incarnation_id.as_str(),
                    activation.session_id.as_str(),
                    principal_value.clone(),
                    activation.playback_id.as_str(),
                    activation.request_fingerprint.as_str(),
                    activation.owner_node_id.as_str(),
                    activation.lease_expires_at_ms,
                    activation.recipe_json.as_str(),
                    activation.response_json.as_str(),
                    activation.media_origin_ms,
                    activation.now_ms,
                    activation.publication_ready_at_ms,
                    activation.recovery_epoch.as_str(),
                    MAX_CURRENT_PER_USER,
                    request_id,
                    lease_resource.as_str(),
                    MAX_SESSION_ROWS_PER_USER,
                    MAX_OWNED,
                    removed_owner_key.as_str(),
                    predecessor_incarnation
                ),
            ),
        ];
    // Without a predecessor the supersede predicate cannot match. Keep the
    // guarded sharing statement sequence intact and leave loser cleanup to
    // the update after the pointer write.
    if !predecessor_incarnation.is_empty() || authority.is_some() || receiver.is_some() {
        statements.push((
                format!("UPDATE media_sessions SET state = 'ended', terminal_reason = 'superseded', lease_expires_at_ms = $1,
                        publication_ready_at_ms = $2, updated_at_ms = $1
                  WHERE incarnation_id = (SELECT current_incarnation_id
                      FROM media_playback_pointers WHERE {owner_3} AND playback_id = $4)
                    AND incarnation_id != $5 AND state != 'ended' AND {owner_3}
                    AND EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $5 AND session_id = $6
                        AND owner_node_id = $7 AND state = 'active' AND {owner_3})
                    AND $8 != '' AND incarnation_id = $8
                    -- The same ask the pointer write is gated on, and it has
                    -- to be here too. A replicated transaction cannot branch:
                    -- every statement applies or refuses on its own predicates.
                    -- Gating only the pointer left this one free to end the
                    -- predecessor while the pointer stayed put, so a refused
                    -- activation stopped the viewer's session and started
                    -- nothing — strictly worse than the race the compare was
                    -- added to prevent. The three-voter lane caught it; the
                    -- single-writer backend cannot, because there the refusal
                    -- is a rollback.
                    AND ($9 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                      WHERE {owner_3} AND playback_id = $4 AND revision != $9))"),
                params!(
                    activation.now_ms,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                    principal_value.clone(),
                    activation.playback_id.as_str(),
                    activation.incarnation_id.as_str(),
                    activation.session_id.as_str(),
                    activation.owner_node_id.as_str(),
                    predecessor_incarnation,
                    activation.expected_desired_revision.unwrap_or(0)
                ),
            ));
    }
    statements.extend([
        (
            format!(
                "DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session'
                    AND consumer_id IN (
                      SELECT incarnation_id FROM media_sessions
                       WHERE {owner_1} AND playback_id = $2
                         AND incarnation_id != $3 AND state = 'ended'
                         AND updated_at_ms = $4)"
            ),
            params!(
                principal_value.clone(),
                activation.playback_id.as_str(),
                activation.incarnation_id.as_str(),
                activation.now_ms
            ),
        ),
        (
            format!(
                "UPDATE job_leases
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                        revision = revision + 1, updated_at_ms = $1
                  WHERE revision < 9223372036854775807
                    AND EXISTS (SELECT 1 FROM media_sessions AS session
                      WHERE 'session:' || session.incarnation_id = job_leases.resource
                        AND session.{owner_2} AND session.playback_id = $3
                        AND session.incarnation_id != $4 AND session.state = 'ended'
                        AND session.incarnation_id = $5
                        AND session.updated_at_ms = $1
                        AND session.owner_node_id = job_leases.owner_node_id
                        AND session.owner_epoch = job_leases.fence)
                    AND job_leases.resource = 'session:' || $5"
            ),
            params!(
                activation.now_ms,
                principal_value.clone(),
                activation.playback_id.as_str(),
                activation.incarnation_id.as_str(),
                predecessor_incarnation
            ),
        ),
    ]);
    let pointer_result = statements.len();
    statements.extend([
            (
                format!("INSERT INTO media_playback_pointers
                    (user_id, playback_id, current_incarnation_id, updated_at_ms,
                     desired_revision{extra_columns})
                 SELECT {user_value_1}, $2, $3, $4,
                        -- See the SQLite twin: the row records the ask current
                        -- when it was written, and only a writer without the
                        -- column can leave a null here.
                        (SELECT revision FROM media_playback_desired
                          WHERE {owner_1} AND playback_id = $2){extra_values_1}
                  WHERE EXISTS (
                   SELECT 1 FROM media_sessions WHERE incarnation_id = $3 AND session_id = $5
                     AND owner_node_id = $6 AND state = 'active' AND {owner_1})
                   AND (($7 = '' AND NOT EXISTS (
                     SELECT 1 FROM media_playback_pointers
                      WHERE {owner_1} AND playback_id = $2)) OR EXISTS (
                     SELECT 1 FROM media_playback_pointers
                      WHERE {owner_1} AND playback_id = $2
                        AND current_incarnation_id IN ($7, $3)))
                   -- On the `SELECT` only. A row the `SELECT` does not produce
                   -- cannot conflict, so the same predicate on the `ON CONFLICT`
                   -- arm is unreachable, and a guard no test can tell from its
                   -- absence is not a guard. Matches the SQLite twin exactly.
                   AND ($8 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                     WHERE {owner_1} AND playback_id = $2 AND revision != $8))
                   {user_exists_1}
                 ON CONFLICT({owner_column}, playback_id) DO UPDATE SET
                    current_incarnation_id = excluded.current_incarnation_id,
                    updated_at_ms = excluded.updated_at_ms,
                    desired_revision = excluded.desired_revision
                  WHERE media_playback_pointers.current_incarnation_id IN ($7, $3)
                    AND media_playback_pointers.current_incarnation_id
                        != excluded.current_incarnation_id"),
                params!(
                    principal_value.clone(),
                    activation.playback_id.as_str(),
                    activation.incarnation_id.as_str(),
                    activation.now_ms,
                    activation.session_id.as_str(),
                    activation.owner_node_id.as_str(),
                    predecessor_incarnation,
                    activation.expected_desired_revision.unwrap_or(0)
                ),
            ),
            (
                format!("UPDATE media_sessions SET state = 'ended', terminal_reason = 'replaced', lease_expires_at_ms = $1,
                        publication_ready_at_ms = $2, updated_at_ms = $1
                  WHERE incarnation_id = $3 AND session_id = $4 AND state = 'active' AND {owner_5}
                    AND NOT EXISTS (SELECT 1 FROM media_playback_pointers
                      WHERE {owner_5} AND playback_id = $6
                        AND current_incarnation_id = $3)"),
                params!(
                    activation.now_ms,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                    activation.incarnation_id.as_str(),
                    activation.session_id.as_str(),
                    principal_value.clone(),
                    activation.playback_id.as_str()
                ),
            ),
            (
                format!("UPDATE job_leases
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                        revision = revision + 1, updated_at_ms = $1
                  WHERE resource = $2 AND owner_node_id = $3 AND fence = 1
                    AND revision < 9223372036854775807
                    AND EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $4 AND session_id = $5 AND state = 'ended'
                        AND updated_at_ms = $1 AND {owner_6})"),
                params!(
                    activation.now_ms,
                    lease_resource.as_str(),
                    activation.owner_node_id.as_str(),
                    activation.incarnation_id.as_str(),
                    activation.session_id.as_str(),
                    principal_value.clone()
                ),
            ),
            (
                "DELETE FROM job_leases WHERE resource = $1 AND owner_node_id = $2
                    AND fence = 1 AND revision = 1
                    AND NOT EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $3)".to_owned(),
                params!(
                    lease_resource.as_str(),
                    activation.owner_node_id.as_str(),
                    activation.incarnation_id.as_str()
                ),
            ),
        ]);
    if let Some(authority) = authority {
        let Some(guard) =
            super::sharing_source_sessions::source_activation_guard(authority, activation)?
        else {
            return Ok(None);
        };
        statements = statements
            .into_iter()
            .map(ordered_source_lifecycle_statement)
            .collect::<Result<Vec<_>, _>>()?;
        statements.insert(0, source_statement(guard)?);
    }
    if let Some(receiver) = receiver {
        let Some(guard) = super::sharing_receiver_sessions::receiver_activation_guard(
            receiver,
            activation,
            super::sharing::wall_clock_ms()?,
        )?
        else {
            return Ok(None);
        };
        statements.insert(0, source_statement(guard)?);
        statements.extend(
            super::sharing_receiver_sessions::receiver_activation_binding(receiver, activation)?
                .into_iter()
                .map(source_statement)
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    if let Some(plex) = plex {
        statements.insert(0, source_statement(plex.guard.clone())?);
        statements.extend(
            plex.binding
                .iter()
                .cloned()
                .map(source_statement)
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    if let Some(user_id) = activation.principal.local_user_id() {
        statements.push((
            super::jellyfin_play::SUPERSEDE_AT_NATIVE_POINTER.to_owned(),
            params!(
                user_id,
                activation.playback_id.as_str(),
                activation.incarnation_id.as_str(),
                activation
                    .now_ms
                    .saturating_add(super::jellyfin_play::JELLYFIN_TERMINAL_PLAY_TTL_MS),
                activation.request_id.as_deref().unwrap_or("")
            ),
        ));
    }
    let statement_count = statements.len();
    // `txn` already answers a StoreError. Re-wrapping it would bury the
    // exact commit-unknown timeout under a second "database error:" prefix,
    // and the caller's exact activation reconciler must still recognise it.
    let committed = store.session_client().txn(method, statements).await;
    #[cfg(any(feature = "hiqlite-contract-tests", feature = "fixtures"))]
    let committed = match committed {
        Ok(results)
            if authority.is_some()
                && results.iter().all(Result::is_ok)
                && source_activation_answer_lost(activation) =>
        {
            Err(StoreError::Database(
                super::hiqlite::REPLICATED_STORE_TIMEOUT.to_owned(),
            ))
        }
        other => other,
    };
    let committed = match committed {
        Ok(committed) => committed,
        Err(error)
            if (authority.is_some()
                && super::sharing_source_sessions::source_write_refused(&error))
                || (receiver.is_some()
                    && super::sharing_receiver_sessions::receiver_write_refused(&error))
                || (plex.is_some() && super::sharing_plex_sessions::plex_write_refused(&error)) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let mut changed = match committed
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)
    {
        Ok(changed) => changed,
        Err(error)
            if (authority.is_some()
                && super::sharing_source_sessions::source_write_refused(&error))
                || (receiver.is_some()
                    && super::sharing_receiver_sessions::receiver_write_refused(&error))
                || (plex.is_some() && super::sharing_plex_sessions::plex_write_refused(&error)) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // A Plex hook has the receiver's shape: one leading guard and a
    // two-statement binding.
    let adjunct = receiver.is_some() || plex.is_some();
    if authority.is_some() || adjunct {
        if changed.first().copied() != Some(0) {
            return Err(crate::sharing::invalid());
        }
        changed.remove(0);
    }
    if adjunct {
        if changed.len() < 2
            || changed.last().copied() != Some(0)
            || !matches!(changed.get(changed.len() - 2), Some(0 | 1))
        {
            return Err(crate::sharing::invalid());
        }
        changed.truncate(changed.len() - 2);
    }
    let statement_count =
        statement_count - usize::from(authority.is_some()) - if adjunct { 3 } else { 0 };
    let fresh_activation = changed.first().copied() == Some(1)
        && changed.get(1).copied() == Some(1)
        && changed.get(pointer_result).copied() == Some(1)
        && changed.get(pointer_result + 1).copied() == Some(0);
    // The optimistic pointer read above may lose a race to this exact
    // activation and a later renewal. Every write in that replay path is
    // guarded inside the transaction, so the only valid alternative to a
    // fresh activation is a wholly read-only transaction. The exact
    // post-transaction projection below distinguishes that replay from a
    // transaction which merely failed all of its preconditions.
    let transaction_replay =
        changed.len() == statement_count && changed.iter().all(|affected| *affected == 0);
    if !fresh_activation && !transaction_replay {
        return Ok(None);
    }
    // INSERT conflict is an idempotent replay, not proof that every field
    // still equals the activation input. Handoff settlement, renewal, or
    // takeover may already have advanced the durable row. Return an exact
    // post-commit projection so replay cannot regress a finite/ready fence
    // or overwrite progress in the route cache. Read failure remains
    // commit-unknown to the caller's exact activation reconciler.
    let route_cols = "__PLURX_ROUTE_PROJECTION__";
    let projection = store
        .session_client()
        // authority: the post-commit projection must observe this activation and any later writer of the route or pointer.
        .query_consistent_map::<RoutePointerRow, _>(
            method,
            format!(
                "SELECT {route_cols},
                        (SELECT current_incarnation_id FROM media_playback_pointers
                          WHERE {owner_1} AND playback_id = $2) AS committed_pointer
                   FROM media_sessions WHERE incarnation_id = $3"
            ),
            params!(
                principal_value.clone(),
                activation.playback_id.as_str(),
                activation.incarnation_id.as_str()
            ),
        )
        .await?
        .into_iter()
        .next()
        .map(|row| row.0.map(|route| (route, row.1)))
        .transpose()?
        .filter(|(route, _)| activation_route_matches(route, activation));
    let Some((route, committed_pointer)) = projection else {
        return Ok(None);
    };
    if committed_pointer.as_deref() != Some(activation.incarnation_id.as_str()) {
        return Ok(None);
    }
    // Takeover may have advanced the predecessor between the pointer read
    // and this transaction. Once the CAS above ends that incarnation it
    // can no longer advance, so this post-commit row is the authoritative
    // owner/epoch the terminal projection must acknowledge.
    let predecessor = match (!predecessor_incarnation.is_empty()).then_some(predecessor_incarnation)
    {
        Some(incarnation) => route_by(method, store, "incarnation_id", incarnation)
            .await?
            .filter(|route| route.principal == activation.principal),
        None => None,
    };
    Ok(Some(MediaSessionActivationOutcome { route, predecessor }))
}

#[async_trait]
impl MediaSessionStore for HiqliteAuthStore {
    async fn observe_candidate_recovery(
        &self,
        observation: &crate::store::CandidateRecoveryObservation,
        now_ms: i64,
    ) -> Result<Option<crate::store::CandidateRecoveryMemory>, StoreError> {
        if !observation.valid(now_ms) {
            return Ok(None);
        }
        let scope = observation.scope.key().expect("validated scope");
        let r = &observation.route;
        let s = &observation.scope;
        let results = self
            .session_client()
            .txn(
                "observe_candidate_recovery",
                [
                    (
                        crate::store::candidate_recovery::PRUNE_SQL,
                        params!(now_ms.saturating_sub(86_400_000)),
                    ),
                    (
                        crate::store::candidate_recovery::OBSERVE_SQL,
                        params!(
                            scope,
                            hex::encode(observation.recipe_digest),
                            observation.cause.as_str(),
                            observation.event_id.clone(),
                            s.user_id,
                            s.playback_id.clone(),
                            s.recovery_epoch.clone(),
                            now_ms,
                            r.incarnation_id.clone(),
                            r.session_id.clone(),
                            r.owner_node_id.clone(),
                            r.owner_epoch,
                            r.recipe_json.clone(),
                            s.file_id,
                            s.source_size,
                            s.source_mtime,
                            i64::from(observation.quality_step)
                        ),
                    ),
                ],
            )
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if results.get(1).copied().unwrap_or(0) == 0 {
            return Ok(None);
        }
        self.candidate_recovery_memory(s).await.map(Some)
    }

    async fn candidate_recovery_memory(
        &self,
        scope: &crate::store::CandidateRecoveryScope,
    ) -> Result<crate::store::CandidateRecoveryMemory, StoreError> {
        let Some(key) = scope.key() else {
            return Ok(crate::store::CandidateRecoveryMemory::default());
        };
        let rows = self
            .session_client()
            // authority: the recovery budget must include the failure just committed, or lag re-offers that recipe.
            .query_consistent_map::<CandidateRecoveryRecipeRow, _>(
                "candidate_recovery_memory",
                crate::store::candidate_recovery::READ_SQL,
                params!(key),
            )
            .await?;
        Ok(crate::store::candidate_recovery::memory(
            rows.into_iter().map(|r| (r.0, r.1)).collect(),
        ))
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
        let selection = desired.map(|write| FoldedSelection {
            user_id,
            request_id,
            incarnation_id,
            playback_id,
            write,
            now_ms,
        });
        let fingerprint = request_fingerprint.to_ascii_lowercase();
        let method = "claim_media_session_request";
        let entry = claim_entry(method, self, user_id, playback_id, request_id).await?;
        let already_recorded = entry.row.is_some();
        // The guarded insert enforces both live and retained quotas and
        // commits the selection under the new claim. Unrelated retention
        // and repair can wait for the existing maintenance loop. A reopen
        // (the playback has a pointer or preparation) cannot pass its
        // new-playback predicate, so it skips straight to maintenance and the
        // ordinary insert, which re-reads the row itself if it is refused.
        let claim = if !already_recorded && entry.playback_known {
            self.maintain_media_sessions(now_ms).await?;
            claim_new_request(
                self,
                user_id,
                request_id,
                &fingerprint,
                playback_id,
                incarnation_id,
                now_ms,
                claim_expires_at_ms,
                selection.as_ref(),
            )
            .await?
        } else if !already_recorded
            && try_insert_request_claim(
                self,
                user_id,
                request_id,
                &fingerprint,
                playback_id,
                incarnation_id,
                now_ms,
                claim_expires_at_ms,
                selection.as_ref(),
                true,
            )
            .await?
        {
            MediaSessionRequestClaim::Acquired {
                incarnation_id: incarnation_id.to_owned(),
            }
        } else {
            // A retained row or a refused insert may need the old cleanup
            // before replay, reacquisition, or a capacity retry. Re-read
            // after cleanup because a concurrent claim can also win.
            self.maintain_media_sessions(now_ms).await?;
            if let Some(row) = request_row(method, self, user_id, request_id).await? {
                claim_existing_or_reacquire(
                    method,
                    self,
                    row,
                    user_id,
                    request_id,
                    &fingerprint,
                    playback_id,
                    incarnation_id,
                    now_ms,
                    claim_expires_at_ms,
                    selection.as_ref(),
                )
                .await?
            } else {
                claim_new_request(
                    self,
                    user_id,
                    request_id,
                    &fingerprint,
                    playback_id,
                    incarnation_id,
                    now_ms,
                    claim_expires_at_ms,
                    selection.as_ref(),
                )
                .await?
            }
        };
        // The ask is read back only for a claim this call acquired; the
        // statement wrote it under the claim's own predicate.
        let recorded = match (&claim, selection.as_ref()) {
            (MediaSessionRequestClaim::Acquired { .. }, Some(_)) => Some(
                desired_row("claim_media_session_request", self, user_id, playback_id)
                    .await?
                    .ok_or_else(|| StoreError::Database("desired selection vanished".to_owned()))?,
            ),
            _ => None,
        };
        Ok((claim, recorded))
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
        let ownership = LocalSessionSql::load(self).await?;
        let owner = ownership.equals(1);
        let owner_column = ownership.column();
        let principal_columns = ownership.insert_columns();
        let principal_values = ownership.insert_values(1);
        let existing_user = ownership.existing_user(1);
        Ok(self
            .session_client()
            .execute("record_library_channel_session_recipe",
                format!("INSERT INTO library_channel_session_recipes
                    (user_id, request_id, incarnation_id, recipe_json, created_at_ms{principal_columns})
                 SELECT $1, $2, $3, $4, $5{principal_values}
                  WHERE EXISTS (SELECT 1 FROM media_session_requests
                    WHERE {owner} AND request_id = $2 AND incarnation_id = $3
                      AND state = 'starting' AND claim_expires_at_ms > $5)
                 {existing_user}
                 ON CONFLICT({owner_column}, request_id) DO UPDATE SET
                    incarnation_id = excluded.incarnation_id,
                    recipe_json = excluded.recipe_json,
                    created_at_ms = excluded.created_at_ms"),
                params!(user_id, request_id, incarnation_id, recipe_json, now_ms),
            )
            .await?
            == 1)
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
        let ownership = LocalSessionSql::load(self).await?;
        let owner = ownership.equals(3);
        let existing_user = ownership.existing_user(3);
        Ok(self
            .session_client()
            .execute(
                "assign_media_session_request_owner",
                format!(
                    "UPDATE media_session_requests SET owner_node_id = $1, updated_at_ms = $2
                  WHERE {owner} AND request_id = $4 AND incarnation_id = $5
                    AND state = 'starting' AND claim_expires_at_ms > $2
                    AND (owner_node_id IS NULL OR owner_node_id = $1){existing_user}"
                ),
                params!(owner_node_id, now_ms, user_id, request_id, incarnation_id),
            )
            .await?
            == 1)
    }

    async fn activate_media_session(
        &self,
        activation: &MediaSessionActivation,
    ) -> Result<Option<MediaSessionActivationOutcome>, StoreError> {
        validate_activation(activation)?;
        activate_with_authority(
            "activate_media_session",
            self,
            activation,
            None,
            None,
            None,
            None,
        )
        .await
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
        activate_with_authority(
            "activate_receiver_media_session",
            self,
            activation,
            None,
            Some(authority),
            None,
            None,
        )
        .await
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
        let Some(plex) = super::sharing_plex_sessions::plex_activation_statements(
            super::sharing::Backend::sharing_is_replicated(self),
            authority,
            activation,
            row,
            members,
            super::sharing::wall_clock_ms()?,
        )?
        else {
            return Ok(None);
        };
        activate_with_authority(
            "activate_plex_media_session",
            self,
            activation,
            None,
            None,
            Some(&plex),
            None,
        )
        .await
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
        activate_with_authority(
            "activate_source_media_session",
            self,
            activation,
            Some(authority),
            None,
            None,
            None,
        )
        .await
    }

    async fn prepare_media_session(
        &self,
        preparation: &crate::domain::MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_preparation(preparation)?;
        let layout = LocalSessionSql::load(self).await?;
        let predecessor = route_by(
            "prepare_media_session",
            self,
            "incarnation_id",
            &preparation.expected_predecessor_incarnation_id,
        )
        .await?;
        if !predecessor.as_ref().is_some_and(|predecessor| {
            predecessor.principal == preparation.principal
                && predecessor.owner_node_id == preparation.expected_predecessor_owner_node_id
                && predecessor.owner_epoch == preparation.expected_predecessor_owner_epoch
                && predecessor.state == "active"
        }) {
            return Ok(None);
        }
        // authority: a committed quality cancellation must fence this preparation before it is admitted
        let bindings = timeout_store(self.session_client().query_consistent_map::<PreparationCancellationBinding, _>("prepare_media_session",
            "SELECT cancellation_key FROM quality_preparation_owners WHERE staged_incarnation_id = $1", params!(preparation.incarnation_id.as_str()))).await?;
        if bindings.first().is_some_and(|binding| {
            binding.0
                != preparation
                    .quality_cancellation_key
                    .as_deref()
                    .unwrap_or("")
        }) {
            return Ok(None);
        }
        if let Some(key) = preparation.quality_cancellation_key.as_ref() {
            if self.quality_cancellation_receipt(key).await?.is_some() {
                return Ok(None);
            }
        }
        // Replay by exact identity, before anything is attempted. The ledger's
        // primary key would otherwise turn an owner's retry into "you already
        // have one".
        if let Some(existing) = staged_row(
            "prepare_media_session",
            self,
            &preparation.principal,
            &preparation.playback_id,
        )
        .await?
        {
            if preparation.quality_cancellation_key.is_some() && bindings.is_empty() {
                return Ok(None);
            }
            if existing.staged_incarnation_id != preparation.incarnation_id
                || existing.expected_predecessor_incarnation_id
                    != preparation.expected_predecessor_incarnation_id
            {
                return Ok(None);
            }
            return Ok(route_by(
                "prepare_media_session",
                self,
                "incarnation_id",
                &preparation.incarnation_id,
            )
            .await?
            .filter(|route| preparation_route_matches(route, preparation)));
        }
        // The same fixed statement builder is concatenated after abort for an
        // occupied-slot rejoin, so admission and replay cannot drift between
        // the two entry points.
        let statements = prepare_statements(preparation, layout)?;
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let changed = self
            .session_client()
            .txn("prepare_media_session", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if changed.first().copied() != Some(1)
            || changed.get(1).copied() != Some(1)
            || changed.get(2).copied() != Some(1)
        {
            return Ok(None);
        }
        // The exact post-commit projection. `route_by` alone would accept a
        // row an unrelated writer produced, so the ledger is re-read too and
        // both have to agree on the same successor.
        let route = route_by(
            "prepare_media_session",
            self,
            "incarnation_id",
            &preparation.incarnation_id,
        )
        .await?
        .filter(|route| preparation_route_matches(route, preparation));
        let staged = staged_row(
            "prepare_media_session",
            self,
            &preparation.principal,
            &preparation.playback_id,
        )
        .await?;
        let staged_is_ours = staged.map(|staged| staged.staged_incarnation_id).as_deref()
            == Some(preparation.incarnation_id.as_str());
        let Some(route) = route.filter(|_| staged_is_ours) else {
            // There is nothing to roll back — a replicated transaction that
            // commits has committed — so the cleanup is explicit. Without it a
            // caller told it lost would leave a live staged row holding the
            // one-per-playback slot and a slot of the user's admission cap,
            // with nobody left who would ever commit or abort it. The SQLite
            // twin reaches the same durable state by rolling back.
            if staged_is_ours {
                if let Some(predecessor) = route_by(
                    "prepare_media_session",
                    self,
                    "incarnation_id",
                    &preparation.expected_predecessor_incarnation_id,
                )
                .await?
                {
                    self.abort_media_session_preparation(
                        &preparation.principal,
                        &preparation.playback_id,
                        &MediaSessionPreparationAbortRequest {
                            staged_incarnation_id: preparation.incarnation_id.clone(),
                            expected_predecessor_owner_node_id: predecessor.owner_node_id,
                            expected_predecessor_owner_epoch: predecessor.owner_epoch,
                            now_ms: preparation.now_ms,
                        },
                    )
                    .await?;
                }
            }
            return Ok(None);
        };
        Ok(Some(route))
    }

    async fn seal_prepared_output(
        &self,
        seal: &crate::store::PreparedOutputSeal,
    ) -> Result<bool, StoreError> {
        let (sealed_recipe, sealed_response) = seal.sealed_json()?;
        let applied = timeout_store(self.session_client().execute(
            "seal_prepared_output",
            crate::store::prepared_output::SEAL,
            params!(
                seal.already_complete,
                seal.expected_recipe_json.as_str(),
                seal.expected_response_json.as_str(),
                seal.incarnation_id.as_str(),
                seal.session_id.as_str(),
                seal.user_id,
                seal.playback_id.as_str(),
                seal.owner_node_id.as_str(),
                seal.owner_epoch,
                seal.deadline_ms,
                seal.now_ms,
                seal.predecessor_incarnation_id.as_str(),
                seal.predecessor_owner_node_id.as_str(),
                seal.predecessor_owner_epoch,
                sealed_recipe,
                sealed_response,
            ),
        ))
        .await?;
        Ok(applied == 1)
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
        let rows = timeout_store(
            self.session_client()
                // authority: a seal's ownership predicate is confirmed on committed state.
                .query_consistent_map::<SealedRow, _>(
                    "prepared_output_sealed",
                    crate::store::prepared_output::SEALED,
                    params!(
                        seal.already_complete,
                        seal.expected_recipe_json.as_str(),
                        seal.expected_response_json.as_str(),
                        seal.incarnation_id.as_str(),
                        seal.session_id.as_str(),
                        seal.user_id,
                        seal.playback_id.as_str(),
                        seal.owner_node_id.as_str(),
                        seal.owner_epoch,
                        seal.deadline_ms,
                        seal.now_ms,
                        seal.predecessor_incarnation_id.as_str(),
                        seal.predecessor_owner_node_id.as_str(),
                        seal.predecessor_owner_epoch,
                        sealed_recipe,
                        sealed_response,
                    ),
                ),
        )
        .await?;
        Ok(rows.first().is_some_and(|row| row.sealed != 0))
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
        // The revision decision is made by the statement, not by a read
        // followed by a write. Two exchanges for the same playback can
        // otherwise both observe revision 3 and both write 4, which turns a
        // monotone revision into a number two different asks share — and this
        // is a replicated store, so the two exchanges need not even be on the
        // same node.
        let layout = LocalSessionSql::load(self).await?;
        let extra_columns = layout.insert_columns();
        let extra_values = layout.insert_values(1);
        let owner_column = layout.column();
        let owner_exists = layout.existing_user(1);
        let sql = format!("INSERT INTO media_playback_desired
                 (user_id, playback_id, revision, digest, canonical_form, updated_at_ms{extra_columns})
             SELECT $1, $2, 1, $3, $4, $5{extra_values} WHERE 1 = 1{owner_exists}
             ON CONFLICT({owner_column}, playback_id) DO UPDATE SET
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
                 END");
        validate_sql(&sql)?;
        let changed = timeout_store(self.session_client().execute(
            "record_desired_selection",
            sql,
            params!(user_id, playback_id, digest, canonical_form, now_ms),
        ))
        .await?;
        if changed == 0 {
            return Err(StoreError::Task(
                "desired-selection principal is unavailable".into(),
            ));
        }
        desired_row("record_desired_selection", self, user_id, playback_id)
            .await?
            .ok_or_else(|| StoreError::Database("desired selection vanished".to_owned()))
    }

    async fn validation_playback_pointer_desired_revision(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<i64>, StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        let layout = LocalSessionSql::load(self).await?;
        let rows: Vec<PointerRevisionRow> =
            timeout_store(self.session_client().query_consistent_map(
                "validation_playback_pointer_desired_revision",
                format!(
                    "SELECT desired_revision FROM media_playback_pointers
              WHERE {} AND playback_id = $2",
                    layout.equals(1)
                ),
                params!(user_id, playback_id),
            ))
            .await?;
        Ok(rows.first().and_then(|row| row.0))
    }

    async fn validation_write_legacy_playback_pointer(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        incarnation_id: &str,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let user_id = crate::store::local_media_principal_id(principal)?;
        // The replicated twin of the same pre-v49 statement.
        let sql = "INSERT INTO media_playback_pointers
                    (user_id, playback_id, current_incarnation_id, updated_at_ms)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT(user_id, playback_id) DO UPDATE SET
                    current_incarnation_id = excluded.current_incarnation_id,
                    updated_at_ms = excluded.updated_at_ms";
        validate_sql(sql)?;
        timeout_store(self.session_client().execute(
            "validation_write_legacy_playback_pointer",
            sql,
            params!(user_id, playback_id, incarnation_id, now_ms),
        ))
        .await?;
        Ok(())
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
        if let Some(user_id) = principal.local_user_id() {
            return desired_row("desired_selection", self, user_id, playback_id).await;
        }
        self.session_client()
            .query_consistent_map::<PrincipalDesiredRow, _>(
                "desired_selection",
                "SELECT owner_key, principal_kind, user_id, share_grant_id, share_viewer_key,
                    playback_id, revision, digest, canonical_form, updated_at_ms
               FROM media_playback_desired WHERE owner_key = $1 AND playback_id = $2",
                params!(principal.owner_key(), playback_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0)
            .transpose()
    }

    async fn rejoin_media_session_preparation(
        &self,
        staged_incarnation_id: &str,
        preparation: &crate::domain::MediaSessionPreparation,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_preparation(preparation)?;
        let layout = LocalSessionSql::load(self).await?;
        let owner_1 = layout.equals(1);
        let owner_7 = layout.equals(7);
        let assertion_column = layout.column();
        if !valid_uuid(staged_incarnation_id) || staged_incarnation_id == preparation.incarnation_id
        {
            return Err(StoreError::Task(
                "invalid media-session preparation rejoin".to_owned(),
            ));
        }

        // A read narrows proposals to either the named occupied slot or an
        // exact replay. Every mutation remains SQL-gated in the proposal, so
        // a commit racing this read makes the observable ledger CAS reject.
        let existing = staged_row(
            "rejoin_media_session_preparation",
            self,
            &preparation.principal,
            &preparation.playback_id,
        )
        .await?;
        let exact_replay = existing.as_ref().is_some_and(|staged| {
            staged.staged_incarnation_id == preparation.incarnation_id
                && staged.expected_predecessor_incarnation_id
                    == preparation.expected_predecessor_incarnation_id
        });
        if exact_replay {
            // authority: a committed quality cancellation must fence the staged successor before it commits
            let bindings = timeout_store(self.session_client().query_consistent_map::<PreparationCancellationBinding, _>("rejoin_media_session_preparation",
                "SELECT cancellation_key FROM quality_preparation_owners WHERE staged_incarnation_id = $1",
                params!(preparation.incarnation_id.as_str()))).await?;
            if bindings
                .first()
                .map(|binding| binding.0.as_str())
                .unwrap_or("")
                != preparation
                    .quality_cancellation_key
                    .as_deref()
                    .unwrap_or("")
            {
                return Ok(None);
            }
            if let Some(key) = preparation.quality_cancellation_key.as_ref() {
                if self.quality_cancellation_receipt(key).await?.is_some() {
                    return Ok(None);
                }
            }
            return Ok(route_by(
                "rejoin_media_session_preparation",
                self,
                "incarnation_id",
                &preparation.incarnation_id,
            )
            .await?
            .filter(|route| preparation_route_matches(route, preparation)));
        }
        let named_owns_slot = existing
            .as_ref()
            .is_some_and(|staged| staged.staged_incarnation_id == staged_incarnation_id);
        if !named_owns_slot {
            return Ok(None);
        }
        #[cfg(feature = "hiqlite-contract-tests")]
        {
            let ledger_read_pause = {
                let mut pause = REJOIN_LEDGER_READ_PAUSE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pause.take()
            };
            if let Some((reached, release)) = ledger_read_pause {
                let _ = reached.send(());
                let _ = release.await;
            }
        }

        // Hiqlite executes this ordered vector as one Raft proposal. The
        // preparation's pointer/admission/empty-ledger predicates therefore
        // observe the abort statements that precede them.
        let mut statements = abort_statements(
            crate::store::local_media_principal_id(&preparation.principal)?,
            &preparation.playback_id,
            staged_incarnation_id,
            &preparation.expected_predecessor_owner_node_id,
            preparation.expected_predecessor_owner_epoch,
            preparation.now_ms,
            layout,
        );
        // Rejoin may release the ledger only after the named active row was
        // retired by this proposal. Explicit abort deliberately releases an
        // already-ended candidate too; rejoin instead has to preserve that
        // occupied slot when it cannot prove its own replacement path.
        statements.pop();
        statements.push((
            format!(
                "DELETE FROM media_session_preparations
              WHERE {owner_1} AND playback_id = $2 AND staged_incarnation_id = $3
                AND expected_predecessor_incarnation_id = $4
                AND EXISTS (SELECT 1 FROM media_sessions
                  WHERE incarnation_id = $3 AND {owner_1} AND playback_id = $2
                    AND state = 'ended' AND terminal_reason = 'replaced'
                    AND updated_at_ms = $5)
              RETURNING user_id, playback_id, staged_incarnation_id,
                        expected_predecessor_incarnation_id"
            ),
            params!(
                crate::store::local_media_principal_id(&preparation.principal)?,
                preparation.playback_id.as_str(),
                staged_incarnation_id,
                preparation.expected_predecessor_incarnation_id.as_str(),
                preparation.now_ms
            ),
        ));
        let guarded_delete_index = statements.len() - 1;
        statements[guarded_delete_index].1[2] = Param::StmtOutputNamed(0, "incarnation_id".into());
        let mut prepare = prepare_statements(preparation, layout)?;
        // Each stage is observable and the next stage consumes its output.
        // Missing old ledger, refused lease mutation, or refused session
        // insert therefore aborts the proposal before a later statement can
        // mistake pre-existing state for this rejoin's work.
        prepare[0].1[6] = Param::StmtOutputNamed(
            guarded_delete_index,
            "expected_predecessor_incarnation_id".into(),
        );
        let prepare_lease_index = guarded_delete_index + 1;
        prepare[1].1[5] = Param::StmtOutputNamed(prepare_lease_index, "owner_node_id".into());
        let prepare_session_index = prepare_lease_index + 1;
        prepare[2].1[2] = Param::StmtOutputNamed(prepare_session_index, "incarnation_id".into());
        statements.extend(prepare);
        // A zero-row guarded prepare is a normal CAS loss, but not after this
        // proposal has already retired the named candidate. Turn that partial
        // shape into a constraint error so Hiqlite rolls back the whole Raft
        // transaction. The SELECT emits no row on a complete rejoin or on a
        // lost abort, so the assertion is inert on both success paths.
        statements.push((
            format!(
                "INSERT INTO media_session_preparations
                ({assertion_column}, playback_id, staged_incarnation_id,
                 expected_predecessor_incarnation_id, deadline_ms,
                 created_at_ms, updated_at_ms)
             SELECT NULL, $1, $2, $3, $4, $5, $5
              WHERE EXISTS (SELECT 1 FROM media_sessions
                WHERE incarnation_id = $6 AND {owner_7} AND playback_id = $1
                  AND state = 'ended' AND terminal_reason = 'replaced'
                  AND updated_at_ms = $5)
                AND NOT EXISTS (SELECT 1 FROM media_session_preparations
                  WHERE {owner_7} AND playback_id = $1
                    AND staged_incarnation_id = $2
                    AND expected_predecessor_incarnation_id = $3)"
            ),
            params!(
                preparation.playback_id.as_str(),
                preparation.incarnation_id.as_str(),
                preparation.expected_predecessor_incarnation_id.as_str(),
                preparation.deadline_ms,
                preparation.now_ms,
                staged_incarnation_id,
                crate::store::local_media_principal_id(&preparation.principal)?
            ),
        ));
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let statement_count = statements.len();
        let results = match self
            .session_client()
            .txn("rejoin_media_session_preparation", statements)
            .await
        {
            Ok(results) => results,
            Err(error) => {
                let message = error.to_string();
                let guarded_step_lost = [
                    0,
                    guarded_delete_index,
                    prepare_lease_index,
                    prepare_session_index,
                ]
                .into_iter()
                .any(|index| {
                    message.contains(&format!(
                        "StmtIndex({}) does not have observable row output",
                        index + 1
                    ))
                });
                let assertion_failed = message.contains("media_session_preparations.owner_key")
                    || message.contains("media_session_preparations.user_id");
                if guarded_step_lost || assertion_failed {
                    return classify_rejoin_after_attempt(
                        "rejoin_media_session_preparation",
                        self,
                        staged_incarnation_id,
                        preparation,
                    )
                    .await;
                }
                return Err(database_error(error));
            }
        };
        let changed = match results.into_iter().collect::<Result<Vec<_>, _>>() {
            Ok(changed) => changed,
            Err(error) => {
                // The conditional NOT NULL assertion above is the only
                // expected statement error. Hiqlite has rolled the proposal
                // back. Classify only that exact constraint target; unrelated
                // statement errors remain database faults.
                if error
                    .to_string()
                    .contains("media_session_preparations.owner_key")
                    || error
                        .to_string()
                        .contains("media_session_preparations.user_id")
                {
                    return classify_rejoin_after_attempt(
                        "rejoin_media_session_preparation",
                        self,
                        staged_incarnation_id,
                        preparation,
                    )
                    .await;
                }
                return Err(database_error(error));
            }
        };
        if changed.len() != statement_count {
            return Err(StoreError::Task(
                "replicated media-session rejoin returned an incomplete result vector".to_owned(),
            ));
        }

        #[cfg(feature = "hiqlite-contract-tests")]
        {
            let proposal_pause = {
                let mut pause = REJOIN_PROPOSAL_PAUSE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pause.take()
            };
            if let Some((reached, release)) = proposal_pause {
                let _ = reached.send(());
                let _ = release.await;
            }
        }

        // The chained statement outputs make any nonzero result vector proof
        // that this proposal staged the exact replacement. Only that fresh
        // proposal may project from the route after the ledger has already
        // advanced: an all-zero loss must still prove an exact staged replay.
        let fresh_rejoin = changed.iter().any(|affected| *affected != 0);
        if fresh_rejoin {
            let route = route_by(
                "rejoin_media_session_preparation",
                self,
                "incarnation_id",
                &preparation.incarnation_id,
            )
            .await?
            .filter(|route| preparation_route_matches(route, preparation));
            if let Some(route) = route {
                return Ok(Some(route));
            }
        }
        // An all-zero replay/loss and a successful proposal whose replacement
        // was already consumed are both settled by the same durable rule:
        // exact staged replay => Some, named retained => Err, neither => None.
        classify_rejoin_after_attempt(
            "rejoin_media_session_preparation",
            self,
            staged_incarnation_id,
            preparation,
        )
        .await
    }

    async fn staged_media_session_for_playback(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
    ) -> Result<Option<crate::domain::MediaSessionStagedGeneration>, StoreError> {
        if !principal.valid_admission_shape() || playback_id.is_empty() || playback_id.len() > 128 {
            return Err(StoreError::Task(
                "invalid staged media-session lookup".to_owned(),
            ));
        }
        staged_row(
            "staged_media_session_for_playback",
            self,
            principal,
            playback_id,
        )
        .await
    }

    async fn commit_media_session_preparation(
        &self,
        principal: &crate::playback_principal::PlaybackPrincipal,
        playback_id: &str,
        request: &MediaSessionPreparationCommitRequest,
    ) -> Result<Option<crate::domain::MediaSessionPreparationCommit>, StoreError> {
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
        let staged_incarnation_id = request.staged_incarnation_id.as_str();
        let layout = LocalSessionSql::load(self).await?;
        let owner_1 = layout.equals(1);
        let owner_3 = layout.equals(3);
        let owner_4 = layout.equals(4);
        let owner_11 = layout.equals(11);
        let user_exists_3 = layout.existing_user(3);
        let now_ms = request.now_ms;
        let lease_expires_at_ms = request.lease_expires_at_ms;
        let Some(staged) = staged_row(
            "commit_media_session_preparation",
            self,
            principal,
            playback_id,
        )
        .await?
        else {
            // No ledger row. Either it was never staged, or an earlier commit
            // already consumed it — and the pointer is the discriminator.
            return commit_replay(
                "commit_media_session_preparation",
                self,
                user_id,
                playback_id,
                staged_incarnation_id,
                request.control_receipt.as_ref(),
            )
            .await;
        };
        if staged.staged_incarnation_id != staged_incarnation_id {
            // A later preparation holds the slot, which does not make this
            // commit a loss: if the pointer names the incarnation the caller
            // asked about, this exact commit already happened and the replay
            // must read back. Returning `None` here made a retry of a lost
            // response read as "you lost" on this backend and "here is your
            // route" on SQLite.
            return commit_replay(
                "commit_media_session_preparation",
                self,
                user_id,
                playback_id,
                staged_incarnation_id,
                request.control_receipt.as_ref(),
            )
            .await;
        }
        #[cfg(feature = "hiqlite-contract-tests")]
        {
            let ledger_read_pause = {
                let mut pause = PREPARATION_COMMIT_LEDGER_READ_PAUSE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pause.take()
            };
            if let Some((reached, release)) = ledger_read_pause {
                let _ = reached.send(());
                let _ = release.await;
            }
        }
        let adaptive_claim =
            (attempts::Backend::attempt_read(self, attempts::VIEWER_COMMIT_SCHEMA.into())
                .await?
                .as_slice()
                == ["1"])
            .then(|| {
                let layout = if layout.rebuilt {
                    attempt_schema::Layout::Principal
                } else {
                    attempt_schema::Layout::Legacy
                };
                attempts::viewer_commit_claim(
                    layout,
                    attempt_schema::OutageFence::Replicated,
                    &staged,
                    request,
                )
            });
        let adaptive_pointer_guard = adaptive_claim
            .as_ref()
            .map_or("", |claim| claim.pointer_guard.as_str());
        let predecessor_incarnation = staged.expected_predecessor_incarnation_id.clone();
        let staged_lease_resource = format!("session:{}", staged.staged_incarnation_id);
        let receipt_session_id = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.session_id.as_str());
        let receipt_incarnation_id = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.incarnation_id.as_str());
        let receipt_owner_node_id = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.owner_node_id.as_str());
        let receipt_owner_epoch = request
            .control_receipt
            .as_ref()
            .map_or(0, |receipt| receipt.owner_epoch);
        let receipt_client_instance_id = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.client_instance_id.as_str());
        let receipt_sequence = request
            .control_receipt
            .as_ref()
            .map_or(0, |receipt| receipt.sequence);
        let receipt_request_fingerprint = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.request_fingerprint.as_str());
        let receipt_response_json = request
            .control_receipt
            .as_ref()
            .map_or("", |receipt| receipt.response_json.as_str());
        let receipt_expires_at_ms = request
            .control_receipt
            .as_ref()
            .map_or(0, |receipt| receipt.expires_at_ms);
        let receipt_updated_at_ms = request
            .control_receipt
            .as_ref()
            .map_or(0, |receipt| receipt.updated_at_ms);
        // Same sentinel and same shape as the admission predicate: zero is no
        // expectation, and a missing row admits. The gap this closes is the
        // client round trip between announcing a successor and acknowledging
        // it, which is where a viewer changes their mind while a commit is
        // already in flight.
        let expected_desired_revision = request.expected_desired_revision.unwrap_or(0);
        // The pointer advance and the predecessor's retirement in one
        // transaction, both fenced on the exact recorded predecessor. Nothing
        // here reads the pointer to decide what to reap; a pointer that no
        // longer names the predecessor simply fails every guard, and the
        // abort branch below is what turns that into the right outcome.
        let mut statements: Vec<(String, hiqlite::Params)> = vec![
            (
                format!(
                    "UPDATE media_playback_pointers
                    SET current_incarnation_id = $1, updated_at_ms = $2,
                        desired_revision = (SELECT revision FROM media_playback_desired
                          WHERE {owner_3} AND playback_id = $4)
                  WHERE {owner_3} AND playback_id = $4
                    AND current_incarnation_id = $5
                    AND EXISTS (SELECT 1 FROM media_sessions predecessor
                      WHERE predecessor.incarnation_id = $5
                        AND predecessor.owner_node_id = $6
                        AND predecessor.owner_epoch = $7
                        AND predecessor.state = 'active' AND predecessor.{owner_3})
                    AND EXISTS (SELECT 1 FROM media_session_preparations preparation
                      WHERE preparation.{owner_3} AND preparation.playback_id = $4
                        AND preparation.staged_incarnation_id = $1
                        AND preparation.deadline_ms > $2)
                    AND EXISTS (SELECT 1 FROM media_sessions
                      WHERE incarnation_id = $1 AND {owner_3} AND playback_id = $4
                        AND state = 'active'
                        AND CASE WHEN json_valid(recipe_json) THEN
                          COALESCE(json_extract(recipe_json, '$.request.vod_copy_layout.kind'), '') NOT IN ('pending_v1', 'pending_encoded_v1')
                          ELSE TRUE END)
                    AND ($8 = ''
                      OR NOT EXISTS (SELECT 1 FROM media_session_terminal_acks
                        WHERE session_id = $8)
                      OR EXISTS (SELECT 1 FROM media_session_terminal_acks
                        WHERE session_id = $8 AND incarnation_id = $9
                          AND owner_node_id = $10 AND owner_epoch = $11
                          AND client_instance_id = $12 AND sequence = $13
                          AND request_fingerprint = $14 AND response_json = $15
                          AND expires_at_ms = $16 AND updated_at_ms = $17))
                    AND NOT EXISTS (SELECT 1 FROM quality_preparation_owners owner
                      JOIN quality_cancellation_receipts receipt ON receipt.receipt_key = owner.cancellation_key
                      WHERE owner.staged_incarnation_id = $1)
                    AND ($18 = 0 OR NOT EXISTS (SELECT 1 FROM media_playback_desired
                      WHERE {owner_3} AND playback_id = $4 AND revision != $18))
                    AND ($8 = '' OR EXISTS (SELECT 1 FROM media_sessions receipt_predecessor
                      WHERE receipt_predecessor.incarnation_id = $9
                        AND receipt_predecessor.session_id = $8
                        AND receipt_predecessor.owner_node_id = $10
                        AND receipt_predecessor.owner_epoch = $11
                        AND receipt_predecessor.{owner_3}))
                    {user_exists_3}
                    {adaptive_pointer_guard}
                  RETURNING current_incarnation_id"
                ),
                params!(
                    staged.staged_incarnation_id.as_str(),
                    now_ms,
                    user_id,
                    playback_id,
                    predecessor_incarnation.as_str(),
                    request.expected_predecessor_owner_node_id.as_str(),
                    request.expected_predecessor_owner_epoch,
                    receipt_session_id,
                    receipt_incarnation_id,
                    receipt_owner_node_id,
                    receipt_owner_epoch,
                    receipt_client_instance_id,
                    receipt_sequence,
                    receipt_request_fingerprint,
                    receipt_response_json,
                    receipt_expires_at_ms,
                    receipt_updated_at_ms,
                    expected_desired_revision
                ),
            ),
            (
                // The predecessor is given a deadline, not retired. See the
                // SQLite twin for why: state, cause, publication readiness,
                // lease, pins and `job_leases` all stay as they were, so it
                // keeps renewing and keeps serving a client that has not
                // finished switching. Its owner ends it on the tick it
                // already runs; the maintenance sweep is the backstop for an
                // owner that stops running.
                //
                // Still guarded on the pointer naming the successor, like
                // every other statement in this transaction: the guard makes
                // the whole set apply or not apply together, which is the
                // property the two backends are checked against.
                format!(
                    "UPDATE media_sessions
                    SET drain_deadline_ms = $1, updated_at_ms = $2
                  WHERE incarnation_id = $3 AND state != 'ended' AND {owner_4}
                    AND drain_deadline_ms IS NULL
                    AND EXISTS (SELECT 1 FROM media_playback_pointers
                      WHERE {owner_4} AND playback_id = $5
                        AND current_incarnation_id = $6)"
                ),
                params!(
                    now_ms.saturating_add(MEDIA_SESSION_DRAIN_MS),
                    now_ms,
                    predecessor_incarnation.as_str(),
                    user_id,
                    playback_id,
                    staged.staged_incarnation_id.as_str()
                ),
            ),
            (
                // The successor stops being a candidate and starts being a
                // stream, so it stops carrying the candidate's clock. Both
                // halves move: the row, and the `job_leases` fence renewal
                // reads. Without this it would be ended by maintenance at the
                // moment the preparation would have expired, taking the
                // playback's pointer with it.
                format!(
                    "UPDATE media_sessions
                    SET lease_expires_at_ms = $1, updated_at_ms = $2
                  WHERE incarnation_id = $3 AND state = 'active' AND {owner_4}
                    AND EXISTS (SELECT 1 FROM media_playback_pointers
                      WHERE {owner_4} AND playback_id = $5
                        AND current_incarnation_id = $3)"
                ),
                params!(
                    lease_expires_at_ms,
                    now_ms,
                    staged.staged_incarnation_id.as_str(),
                    user_id,
                    playback_id
                ),
            ),
            (
                format!(
                    "UPDATE job_leases
                    SET expires_at_ms = $1, revision = revision + 1, updated_at_ms = $2
                  WHERE resource = $3 AND revision < 9223372036854775807
                    AND EXISTS (SELECT 1 FROM media_sessions successor
                      WHERE successor.{owner_4} AND successor.playback_id = $5
                        AND successor.incarnation_id = $6 AND successor.state = 'active'
                        AND successor.owner_node_id = job_leases.owner_node_id
                        AND successor.owner_epoch = job_leases.fence)
                    AND EXISTS (SELECT 1 FROM media_playback_pointers
                      WHERE {owner_4} AND playback_id = $5
                        AND current_incarnation_id = $6)"
                ),
                params!(
                    lease_expires_at_ms,
                    now_ms,
                    staged_lease_resource.as_str(),
                    user_id,
                    playback_id,
                    staged.staged_incarnation_id.as_str()
                ),
            ),
            (
                format!(
                    "DELETE FROM media_session_preparations
                  WHERE {owner_1} AND playback_id = $2 AND staged_incarnation_id = $3
                    AND EXISTS (SELECT 1 FROM media_playback_pointers
                      WHERE {owner_1} AND playback_id = $2
                        AND current_incarnation_id = $3)"
                ),
                params!(user_id, playback_id, staged.staged_incarnation_id.as_str()),
            ),
        ];
        // Every dependent write consumes the pointer CAS's observable output.
        // When another proposal commits after the optimistic ledger read, the
        // first statement returns no row and Hiqlite fails parameter
        // resolution for statement one. That statement error rolls the whole
        // Raft transaction back before a replay can renew the already-current
        // successor or alter its job lease.
        statements[1].1[5] = Param::StmtOutputNamed(0, "current_incarnation_id".into());
        if let Some(receipt) = &request.control_receipt {
            if receipt.incarnation_id != predecessor_incarnation {
                return Ok(None);
            }
            statements.push((
                format!(
                    "INSERT INTO media_session_terminal_acks
                    (incarnation_id, session_id, owner_node_id, owner_epoch,
                     client_instance_id, sequence, request_fingerprint, response_json,
                     expires_at_ms, updated_at_ms)
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10
                  WHERE EXISTS (SELECT 1 FROM media_playback_pointers
                    WHERE {owner_11} AND playback_id = $12
                      AND current_incarnation_id = $13)
                 ON CONFLICT(session_id) DO NOTHING"
                ),
                params!(
                    receipt.incarnation_id.as_str(),
                    receipt.session_id.as_str(),
                    receipt.owner_node_id.as_str(),
                    receipt.owner_epoch,
                    receipt.client_instance_id.as_str(),
                    receipt.sequence,
                    receipt.request_fingerprint.as_str(),
                    receipt.response_json.as_str(),
                    receipt.expires_at_ms,
                    receipt.updated_at_ms,
                    user_id,
                    playback_id,
                    staged.staged_incarnation_id.as_str()
                ),
            ));
        }
        let pointer_index = if let Some(claim) = adaptive_claim {
            // Keep the claim in this Raft proposal, surrounding only the
            // existing pointer CAS. The following write still consumes that
            // exact statement's observable output.
            statements[1].1[5] = Param::StmtOutputNamed(1, "current_incarnation_id".into());
            statements.insert(0, (claim.open, params!()));
            statements.insert(2, (claim.close, params!()));
            1
        } else {
            0
        };
        let cas_loss = if pointer_index == 0 {
            "StmtIndex(1) does not have observable row output"
        } else {
            "StmtIndex(2) does not have observable row output"
        };
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let statement_count = statements.len();
        let results = match self
            .session_client()
            .txn("commit_media_session_preparation", statements)
            .await
        {
            Ok(results) => results,
            Err(error) => {
                if error.to_string().contains(cas_loss) {
                    return classify_preparation_commit_cas_loss(
                        "commit_media_session_preparation",
                        self,
                        user_id,
                        playback_id,
                        request,
                    )
                    .await;
                }
                return Err(database_error(error));
            }
        };
        let changed = match results.into_iter().collect::<Result<Vec<_>, _>>() {
            Ok(changed) => changed,
            Err(error) => {
                if error.to_string().contains(cas_loss) {
                    return classify_preparation_commit_cas_loss(
                        "commit_media_session_preparation",
                        self,
                        user_id,
                        playback_id,
                        request,
                    )
                    .await;
                }
                return Err(database_error(error));
            }
        };
        if changed.len() != statement_count {
            return Err(StoreError::Task(
                "replicated media-session preparation commit returned an incomplete result vector"
                    .to_owned(),
            ));
        }
        let fresh_commit = changed.get(pointer_index).copied() == Some(1);
        if !fresh_commit {
            // Defensive fallback for clients which report a zero affected-row
            // result instead of surfacing the missing statement output. The
            // output chain still made the proposal mutation-free; exact
            // durable replay wins, otherwise an owner-fenced abort releases a
            // genuinely rejected preparation.
            return classify_preparation_commit_cas_loss(
                "commit_media_session_preparation",
                self,
                user_id,
                playback_id,
                request,
            )
            .await;
        }
        let pointer = self
            .session_client()
            .query_consistent_map::<PointerRow, _>(
                "commit_media_session_preparation",
                format!(
                    "SELECT current_incarnation_id FROM media_playback_pointers
                  WHERE {owner_1} AND playback_id = $2"
                ),
                params!(user_id, playback_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0);
        if pointer.as_deref() != Some(staged.staged_incarnation_id.as_str()) {
            // The pointer moved: a newer player generation is current. Abort
            // the staged successor rather than reap that generation — this is
            // the clause the whole predecessor-recording design exists for.
            self.abort_media_session_preparation(
                principal,
                playback_id,
                &MediaSessionPreparationAbortRequest {
                    staged_incarnation_id: staged.staged_incarnation_id.clone(),
                    expected_predecessor_owner_node_id: request
                        .expected_predecessor_owner_node_id
                        .clone(),
                    expected_predecessor_owner_epoch: request.expected_predecessor_owner_epoch,
                    now_ms,
                },
            )
            .await?;
            return Ok(None);
        }
        let route = route_by(
            "commit_media_session_preparation",
            self,
            "incarnation_id",
            &staged.staged_incarnation_id,
        )
        .await?
        .filter(|route| route.state == "active" && &route.principal == principal);
        let Some(route) = route else {
            return Ok(None);
        };
        let predecessor = route_by(
            "commit_media_session_preparation",
            self,
            "incarnation_id",
            &predecessor_incarnation,
        )
        .await?
        .filter(|route| &route.principal == principal);
        let control_receipt = if let Some(receipt) = &request.control_receipt {
            let retained = self
                .media_session_terminal_ack(&receipt.session_id, request.now_ms)
                .await?;
            if retained.as_ref() != Some(receipt) {
                return Ok(None);
            }
            retained
        } else {
            None
        };
        Ok(Some(crate::domain::MediaSessionPreparationCommit {
            route,
            predecessor,
            control_receipt,
        }))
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
        // Ledger-scoped in every statement, which is the safety property:
        // without a ledger row naming it, this cannot end an incarnation. An
        // abort aimed at a successor that already committed ends nothing.
        let layout = LocalSessionSql::load(self).await?;
        let statements = abort_statements(
            user_id,
            playback_id,
            &request.staged_incarnation_id,
            &request.expected_predecessor_owner_node_id,
            request.expected_predecessor_owner_epoch,
            request.now_ms,
            layout,
        );
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        self.session_client()
            .txn("abort_media_session_preparation", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        // The projection, not the row counts: an abort that finds the staged
        // row already ended and its ledger row already gone is an idempotent
        // replay and must read the same as the first one.
        if staged_row(
            "abort_media_session_preparation",
            self,
            principal,
            playback_id,
        )
        .await?
        .is_some_and(|staged| staged.staged_incarnation_id == request.staged_incarnation_id)
        {
            return Ok(None);
        }
        // The same predicate the SQLite twin uses, and it has to be: this
        // reports success only for a row that is ended, carries the abort's
        // own terminal cause, and belongs to the playback the caller named.
        Ok(route_by(
            "abort_media_session_preparation",
            self,
            "incarnation_id",
            &request.staged_incarnation_id,
        )
        .await?
        .filter(|route| {
            route.state == "ended"
                && route.terminal_reason.as_deref() == Some("replaced")
                && route.principal
                    == (crate::playback_principal::PlaybackPrincipal::LocalUser { user_id })
                && route.playback_id == playback_id
        }))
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
        let layout = LocalSessionSql::load(self).await?;
        let owner_1 = layout.equals(1);
        let owner_3 = layout.equals(3);
        let owner_5 = layout.equals(5);
        let user_exists_5 = layout.existing_user(5);
        let request_id = activation.request_id.as_deref().unwrap_or("");
        let lease_resource = format!("session:{}", activation.incarnation_id);
        match settlement {
            MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms,
            } => {
                let valid_publication = if activation.expected_predecessor_incarnation_id.is_some()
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
                // Confirmation is an exact-state mutation: a replay writes
                // the same publication boundary and timestamp, while the
                // sentinel guard turns an already-committed replay into zero
                // changed rows. Use the bounded idempotent-write path so an
                // ambiguous client timeout cannot strand a committed
                // activation behind a lost response.
                let changed = self
                    .session_client()
                    .execute_idempotent(
                        "settle_media_session_activation",
                        format!(
                            "UPDATE media_sessions SET publication_ready_at_ms = $1,
                                    updated_at_ms = $2
                              WHERE incarnation_id = $3 AND session_id = $4 AND {owner_5}
                                AND playback_id = $6 AND request_fingerprint = $7
                                AND owner_node_id = $8 AND owner_epoch = 1 AND state = 'active'
                                AND recipe_json = $9 AND response_json = $10
                                AND media_origin_ms = $11
                                AND publication_ready_at_ms = $12
                                AND lease_expires_at_ms = $13 AND lease_expires_at_ms > $2
                                AND EXISTS (SELECT 1 FROM media_playback_pointers
                                  WHERE {owner_5} AND playback_id = $6
                                    AND current_incarnation_id = $3)
                                AND ($14 = '' OR EXISTS (SELECT 1
                                  FROM media_session_requests
                                  WHERE {owner_5} AND request_id = $14
                                    AND incarnation_id = $3 AND request_fingerprint = $7
                                    AND playback_id = $6 AND owner_node_id = $8
                                    AND state = 'starting'))
                                {user_exists_5}"
                        ),
                        params!(
                            publication_ready_at_ms,
                            now_ms,
                            activation.incarnation_id.as_str(),
                            activation.session_id.as_str(),
                            crate::store::local_media_principal_id(&activation.principal)?,
                            activation.playback_id.as_str(),
                            activation.request_fingerprint.as_str(),
                            activation.owner_node_id.as_str(),
                            activation.recipe_json.as_str(),
                            activation.response_json.as_str(),
                            activation.media_origin_ms,
                            MEDIA_SESSION_PUBLICATION_BLOCKED,
                            activation.lease_expires_at_ms,
                            request_id
                        ),
                    )
                    .await?;
                // The route and the pointer in one post-write read. A missing
                // route answers `None` whatever the pointer says, as before.
                let route_cols = "__PLURX_ROUTE_PROJECTION__";
                let (route, committed_pointer) = self
                    .session_client()
                    // authority: the confirmation must observe this write and any later writer of the route or pointer.
                    .query_consistent_map::<RoutePointerRow, _>(
                        "settle_media_session_activation",
                        format!(
                            "SELECT {route_cols},
                                    (SELECT current_incarnation_id FROM media_playback_pointers
                                      WHERE {owner_1} AND playback_id = $2) AS committed_pointer
                               FROM media_sessions WHERE incarnation_id = $3"
                        ),
                        params!(
                            crate::store::local_media_principal_id(&activation.principal)?,
                            activation.playback_id.as_str(),
                            activation.incarnation_id.as_str()
                        ),
                    )
                    .await?
                    .into_iter()
                    .next()
                    .map(|row| row.0.map(|route| (Some(route), row.1)))
                    .transpose()?
                    .unwrap_or((None, None));
                let route = route.filter(|route| {
                    activation_route_matches(route, activation)
                        && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                        // Identity alone would accept a boundary some other
                        // confirmation of this incarnation committed. A
                        // replay of *this* call wrote exactly $1.
                        && route.publication_ready_at_ms == publication_ready_at_ms
                });
                if matches!(changed, 1 | 0)
                    && committed_pointer.as_deref() == Some(activation.incarnation_id.as_str())
                {
                    Ok(route)
                } else {
                    Ok(None)
                }
            }
            MediaSessionActivationSettlement::Abandon => {
                self.session_client()
                    .txn(
                        "settle_media_session_activation",
                        [
                            (
                                format!(
                                    "UPDATE media_session_requests SET state = 'failed',
                                    response_json = NULL, claim_expires_at_ms = $1,
                                    updated_at_ms = $1
                              WHERE $2 != '' AND {owner_3} AND request_id = $2
                                AND incarnation_id = $4 AND request_fingerprint = $5
                                AND playback_id = $6 AND owner_node_id = $7
                                AND state = 'starting'"
                                ),
                                params!(
                                    now_ms,
                                    request_id,
                                    crate::store::local_media_principal_id(&activation.principal)?,
                                    activation.incarnation_id.as_str(),
                                    activation.request_fingerprint.as_str(),
                                    activation.playback_id.as_str(),
                                    activation.owner_node_id.as_str()
                                ),
                            ),
                            (
                                format!(
                                    "UPDATE media_sessions SET state = 'ended',
                                    terminal_reason = 'replaced', lease_expires_at_ms = $1,
                                    publication_ready_at_ms = $2, updated_at_ms = $1
                              WHERE incarnation_id = $3 AND session_id = $4 AND {owner_5}
                                AND playback_id = $6 AND request_fingerprint = $7
                                AND owner_node_id = $8 AND owner_epoch = 1
                                AND state = 'active' AND recipe_json = $9
                                AND response_json = $10 AND media_origin_ms = $11
                                AND ($12 = '' AND publication_ready_at_ms = $2
                                  OR $12 != '' AND EXISTS (SELECT 1
                                  FROM media_session_requests WHERE {owner_5}
                                    AND request_id = $12 AND incarnation_id = $3
                                    AND request_fingerprint = $7 AND playback_id = $6
                                    AND owner_node_id = $8 AND state IN ('failed', 'starting')))"
                                ),
                                params!(
                                    now_ms,
                                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                                    activation.incarnation_id.as_str(),
                                    activation.session_id.as_str(),
                                    crate::store::local_media_principal_id(&activation.principal)?,
                                    activation.playback_id.as_str(),
                                    activation.request_fingerprint.as_str(),
                                    activation.owner_node_id.as_str(),
                                    activation.recipe_json.as_str(),
                                    activation.response_json.as_str(),
                                    activation.media_origin_ms,
                                    request_id
                                ),
                            ),
                            (
                                format!(
                                    "DELETE FROM media_playback_pointers
                              WHERE {owner_1} AND playback_id = $2
                                AND current_incarnation_id = $3
                                AND EXISTS (SELECT 1 FROM media_sessions
                                  WHERE incarnation_id = $3 AND state = 'ended'
                                    AND terminal_reason = 'replaced' AND updated_at_ms = $4
                                    AND {owner_1})"
                                ),
                                params!(
                                    crate::store::local_media_principal_id(&activation.principal)?,
                                    activation.playback_id.as_str(),
                                    activation.incarnation_id.as_str(),
                                    now_ms
                                ),
                            ),
                            (
                                format!(
                                    "UPDATE job_leases SET expires_at_ms = $1,
                                    revision = revision + 1, updated_at_ms = $1
                              WHERE resource = $2 AND owner_node_id = $3 AND fence = 1
                                AND revision < 9223372036854775807
                                AND EXISTS (SELECT 1 FROM media_sessions
                                  WHERE incarnation_id = $4 AND state = 'ended'
                                    AND terminal_reason = 'replaced' AND updated_at_ms = $1
                                    AND {owner_5})"
                                ),
                                params!(
                                    now_ms,
                                    lease_resource.as_str(),
                                    activation.owner_node_id.as_str(),
                                    activation.incarnation_id.as_str(),
                                    crate::store::local_media_principal_id(&activation.principal)?
                                ),
                            ),
                            (
                                format!(
                                    "DELETE FROM cache_consumer_pins
                              WHERE consumer_kind = 'media_session' AND consumer_id = $1
                                AND EXISTS (SELECT 1 FROM media_sessions
                                  WHERE incarnation_id = $1 AND state = 'ended'
                                    AND terminal_reason = 'replaced' AND updated_at_ms = $2
                                    AND {owner_3})"
                                ),
                                params!(
                                    activation.incarnation_id.as_str(),
                                    now_ms,
                                    crate::store::local_media_principal_id(&activation.principal)?
                                ),
                            ),
                        ],
                    )
                    .await?
                    .into_iter()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(database_error)?;
                let route = route_by(
                    "settle_media_session_activation",
                    self,
                    "incarnation_id",
                    &activation.incarnation_id,
                )
                .await?
                .filter(|route| activation_route_matches(route, activation));
                let Some(route) = route else {
                    return Ok(None);
                };
                if activation.request_id.is_none() {
                    return Ok((route.publication_ready_at_ms
                        != MEDIA_SESSION_PUBLICATION_BLOCKED)
                        .then_some(route));
                }
                let request = request_row(
                    "settle_media_session_activation",
                    self,
                    crate::store::local_media_principal_id(&activation.principal)?,
                    activation.request_id.as_deref().unwrap_or_default(),
                )
                .await?;
                let resolved = request.is_some_and(|request| {
                    request.state == "resolved"
                        && request.incarnation_id == activation.incarnation_id
                        && request.request_fingerprint == activation.request_fingerprint
                        && request.playback_id == activation.playback_id
                        && request.owner_node_id.as_deref()
                            == Some(activation.owner_node_id.as_str())
                });
                Ok(
                    (resolved
                        && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED)
                        .then_some(route),
                )
            }
        }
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
        let layout = LocalSessionSql::load(self).await?;
        let live_route_sql = layout.live_local_user("route");
        let owner_1 = layout.equals(1);
        let user_exists_1 = layout.existing_user(1);
        let nonce = uuid::Uuid::new_v4().to_string();
        let results = self.session_client()
            .txn("publish_media_session_activation", [
                (super::jellyfin_play::BIND_NATIVE_PUBLICATION.to_owned(), params!(user_id, request_id, incarnation_id, now_ms, nonce.as_str())),
                (
                format!("UPDATE media_session_requests SET state = 'resolved',
                        response_json = (SELECT route.response_json FROM media_sessions route
                          WHERE route.{owner_1} AND $2 != '' AND route.incarnation_id = $3
                            AND route.state = 'active' AND route.publication_ready_at_ms = 0 {live_route_sql}
                            AND route.lease_expires_at_ms > $4
                            AND route.request_fingerprint = media_session_requests.request_fingerprint
                            AND route.playback_id = media_session_requests.playback_id
                            AND route.owner_node_id = media_session_requests.owner_node_id),
                        claim_expires_at_ms = (SELECT route.lease_expires_at_ms FROM media_sessions route
                          WHERE route.{owner_1} AND route.incarnation_id = $3
                            AND route.state = 'active' AND route.publication_ready_at_ms = 0 {live_route_sql}
                            AND route.lease_expires_at_ms > $4
                            AND route.request_fingerprint = media_session_requests.request_fingerprint
                            AND route.playback_id = media_session_requests.playback_id
                            AND route.owner_node_id = media_session_requests.owner_node_id),
                        updated_at_ms = $4
                  WHERE {owner_1} AND request_id = $2 AND incarnation_id = $3
                    AND state = 'starting'
                    AND EXISTS (SELECT 1 FROM media_sessions route
                      WHERE route.{owner_1} AND route.incarnation_id = $3
                        AND route.state = 'active' AND route.publication_ready_at_ms = 0 {live_route_sql}
                        AND route.lease_expires_at_ms > $4
                        AND route.request_fingerprint = media_session_requests.request_fingerprint
                        AND route.playback_id = media_session_requests.playback_id
                        AND route.owner_node_id = media_session_requests.owner_node_id)
                    {user_exists_1}
                    AND (substr($2,1,9)!='jellyfin:' OR EXISTS(
                      SELECT 1 FROM jellyfin_plays j JOIN jellyfin_login_tokens l
                        ON l.user_id=j.user_id AND l.token_hash=j.token_digest
                        AND l.device_digest=j.device_digest AND l.client_family=j.client_family
                      JOIN tokens t ON t.user_id=l.user_id AND t.token_hash=l.token_hash
                      WHERE j.user_id=$1 AND j.play_id=substr($2,10) AND substr($2,1,9)='jellyfin:' AND j.state='active'
                        AND j.native_incarnation_id=$3 AND j.playback_id=media_session_requests.playback_id
                        AND json_extract(j.payload,'$.native_request_fingerprint')=media_session_requests.request_fingerprint
                        AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=j.item_wire_id AND retired=0)
                        AND EXISTS(SELECT 1 FROM jellyfin_entity_ids WHERE wire_id=j.file_wire_id AND retired=0)))"),
                params!(user_id, request_id, incarnation_id, now_ms),
                ),
                (super::jellyfin_play::SUPERSEDE_NATIVE_PUBLICATION.to_owned(), params!(user_id, request_id, incarnation_id, now_ms, nonce.as_str())),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if request_id.starts_with("jellyfin:") && results.first().copied() != Some(1) {
            return Ok(None);
        }
        let route = live_local_route("publish_media_session_activation", self, incarnation_id)
            .await?
            .filter(|route| {
                route.principal
                    == (crate::playback_principal::PlaybackPrincipal::LocalUser { user_id })
                    && route.state == "active"
                    && route.publication_ready_at_ms == 0
            });
        let Some(route) = route else {
            return Ok(None);
        };
        let request = request_row(
            "publish_media_session_activation",
            self,
            user_id,
            request_id,
        )
        .await?;
        let resolved = request.as_ref().is_some_and(|request| {
            request.state == "resolved"
                && request.incarnation_id == incarnation_id
                && request.request_fingerprint == route.request_fingerprint
                && request.playback_id == route.playback_id
        });
        if !resolved {
            tracing::warn!(
                request_state = request.as_ref().map(|request| request.state.as_str()),
                incarnation_matches = request
                    .as_ref()
                    .is_some_and(|request| request.incarnation_id == incarnation_id),
                fingerprint_matches =
                    request.as_ref().is_some_and(
                        |request| request.request_fingerprint == route.request_fingerprint
                    ),
                playback_matches = request
                    .as_ref()
                    .is_some_and(|request| request.playback_id == route.playback_id),
                owner_matches = request
                    .as_ref()
                    .is_some_and(|request| request.owner_node_id.as_deref()
                        == Some(route.owner_node_id.as_str())),
                "media-session publication refused its request projection"
            );
        }
        Ok(resolved.then_some(route))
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
        let live_local = LocalSessionSql::load(self)
            .await?
            .live_local_user("media_sessions");
        let (statement, expected_not_before_ms) = match proof {
            MediaSessionProjectionCompletion::PredecessorAcknowledged => (
                format!(
                    "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = $1
                  WHERE incarnation_id = $2 AND owner_node_id = $3 AND owner_epoch = $4
                    AND state = 'active' AND publication_ready_at_ms != 0 {live_local}"
                ),
                0,
            ),
            MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                expected_not_before_ms,
            } if expected_not_before_ms > 0
                && expected_not_before_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                && expected_not_before_ms <= now_ms =>
            {
                (
                    format!(
                        "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = $1
                      WHERE incarnation_id = $2 AND owner_node_id = $3 AND owner_epoch = $4
                        AND state = 'active' AND publication_ready_at_ms = $5 {live_local}"
                    ),
                    expected_not_before_ms,
                )
            }
            MediaSessionProjectionCompletion::SafetyBoundaryElapsed { .. } => {
                return Err(StoreError::Task(
                    "invalid media-session handoff safety proof".to_owned(),
                ));
            }
        };
        if expected_not_before_ms == 0 {
            self.session_client()
                .execute(
                    "complete_media_session_handoff",
                    statement,
                    params!(now_ms, incarnation_id, owner_node_id, owner_epoch),
                )
                .await?;
        } else {
            self.session_client()
                .execute(
                    "complete_media_session_handoff",
                    statement,
                    params!(
                        now_ms,
                        incarnation_id,
                        owner_node_id,
                        owner_epoch,
                        expected_not_before_ms
                    ),
                )
                .await?;
        }
        Ok(
            live_local_route("complete_media_session_handoff", self, incarnation_id)
                .await?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "active"
                        && route.publication_ready_at_ms == 0
                }),
        )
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
        let live_local = LocalSessionSql::load(self)
            .await?
            .live_local_user("media_sessions");
        self.session_client()
            .execute(
                "arm_media_session_handoff",
                format!(
                    "UPDATE media_sessions SET publication_ready_at_ms = $1, updated_at_ms = $2
                  WHERE incarnation_id = $3 AND owner_node_id = $4 AND owner_epoch = $5
                    AND state = 'active' AND publication_ready_at_ms = $6 {live_local}
                    AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE request.user_id = media_sessions.user_id
                        AND request.incarnation_id = media_sessions.incarnation_id
                        AND request.state = 'starting')"
                ),
                params!(
                    publication_ready_at_ms,
                    now_ms,
                    incarnation_id,
                    owner_node_id,
                    owner_epoch,
                    MEDIA_SESSION_PUBLICATION_BLOCKED
                ),
            )
            .await?;
        Ok(
            live_local_route("arm_media_session_handoff", self, incarnation_id)
                .await?
                .filter(|route| {
                    route.owner_node_id == owner_node_id
                        && route.owner_epoch == owner_epoch
                        && route.state == "active"
                        && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                }),
        )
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
        self.session_client()
            .execute(
                "arm_media_session_terminal_projection",
                "UPDATE media_sessions SET publication_ready_at_ms = $1, updated_at_ms = $2
                  WHERE incarnation_id = $3 AND owner_node_id = $4 AND owner_epoch = $5
                    AND state = 'ended' AND publication_ready_at_ms = $6",
                params!(
                    projection_safe_at_ms,
                    now_ms,
                    incarnation_id,
                    owner_node_id,
                    owner_epoch,
                    MEDIA_SESSION_PUBLICATION_BLOCKED
                ),
            )
            .await?;
        Ok(route_by(
            "arm_media_session_terminal_projection",
            self,
            "incarnation_id",
            incarnation_id,
        )
        .await?
        .filter(|route| {
            route.owner_node_id == owner_node_id
                && route.owner_epoch == owner_epoch
                && route.state == "ended"
                && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
        }))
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
        let (statement, expected_not_before_ms) = match proof {
            MediaSessionProjectionCompletion::PredecessorAcknowledged => (
                "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = $1
                  WHERE incarnation_id = $2 AND owner_node_id = $3 AND owner_epoch = $4
                    AND state = 'ended' AND publication_ready_at_ms != 0",
                0,
            ),
            MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                expected_not_before_ms,
            } if expected_not_before_ms > 0
                && expected_not_before_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
                && expected_not_before_ms <= now_ms =>
            {
                (
                    "UPDATE media_sessions SET publication_ready_at_ms = 0, updated_at_ms = $1
                      WHERE incarnation_id = $2 AND owner_node_id = $3 AND owner_epoch = $4
                        AND state = 'ended' AND publication_ready_at_ms = $5",
                    expected_not_before_ms,
                )
            }
            MediaSessionProjectionCompletion::SafetyBoundaryElapsed { .. } => {
                return Err(StoreError::Task(
                    "invalid media-session terminal projection safety proof".to_owned(),
                ));
            }
        };
        if expected_not_before_ms == 0 {
            self.session_client()
                .execute(
                    "complete_media_session_terminal_projection",
                    statement,
                    params!(now_ms, incarnation_id, owner_node_id, owner_epoch),
                )
                .await?;
        } else {
            self.session_client()
                .execute(
                    "complete_media_session_terminal_projection",
                    statement,
                    params!(
                        now_ms,
                        incarnation_id,
                        owner_node_id,
                        owner_epoch,
                        expected_not_before_ms
                    ),
                )
                .await?;
        }
        Ok(route_by(
            "complete_media_session_terminal_projection",
            self,
            "incarnation_id",
            incarnation_id,
        )
        .await?
        .filter(|route| {
            route.owner_node_id == owner_node_id
                && route.owner_epoch == owner_epoch
                && route.state == "ended"
                && route.publication_ready_at_ms == 0
        }))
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
        Ok(
            request_row("media_session_request_progress", self, user_id, request_id)
                .await?
                .map(|row| crate::domain::MediaSessionRequestProgress {
                    state: row.state,
                    incarnation_id: row.incarnation_id,
                    claim_expires_at_ms: row.claim_expires_at_ms,
                }),
        )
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
        let ownership = LocalSessionSql::load(self).await?;
        let owner = ownership.equals(2);
        Ok(self
            .session_client()
            .execute(
                "fail_media_session_request",
                format!(
                    "UPDATE media_session_requests SET state = 'failed', claim_expires_at_ms = $1,
                        updated_at_ms = $1
                  WHERE {owner} AND request_id = $3 AND incarnation_id = $4
                    AND state = 'starting'"
                ),
                params!(now_ms, user_id, request_id, incarnation_id),
            )
            .await?
            == 1)
    }

    async fn media_session_route(
        &self,
        session_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(session_id) {
            return Ok(None);
        }
        route_by("media_session_route", self, "session_id", session_id).await
    }

    async fn media_session_route_by_incarnation(
        &self,
        incarnation_id: &str,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        if !valid_uuid(incarnation_id) {
            return Ok(None);
        }
        route_by(
            "media_session_route_by_incarnation",
            self,
            "incarnation_id",
            incarnation_id,
        )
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
        let (owner_predicate, owner) = principal_lookup(principal)?;
        // The pointer and the route it names, in one statement: the route is
        // selected by a sub-select of the pointer's current incarnation. No
        // pointer, or a pointer whose route is gone, still answers `None`.
        let route_cols = "__PLURX_ROUTE_PROJECTION__";
        let sql = format!(
            "SELECT {route_cols} FROM media_sessions
              WHERE incarnation_id = (
                    SELECT current_incarnation_id FROM media_playback_pointers
                     WHERE {owner_predicate} AND playback_id = $2)"
        );
        validate_sql(&sql)?;
        self.session_client()
            // authority: a create's predecessor must be the pointer's committed incarnation, read after the admission claim.
            .query_consistent_map::<RouteRow, _>(
                "media_session_route_for_playback",
                sql,
                params!(owner, playback_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0)
            .transpose()
            .map(|route| route.filter(|route| route.principal == *principal))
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
        let applied = timeout_store(self.session_client().execute(
            "bind_continuous_family",
            crate::store::continuous_family::BIND,
            params!(json, generation, owner_node_id, owner_epoch, now_ms),
        ))
        .await?;
        Ok(applied == 1)
    }

    async fn quality_ledger(
        &self,
        generation: &str,
    ) -> Result<Option<crate::store::QualityLedgerSnapshot>, StoreError> {
        let sql = format!(
            "SELECT {} FROM continuous_quality_ledgers WHERE generation = $1",
            crate::store::quality_ledger::COLUMNS
        );
        let rows = timeout_store(
            self.session_client()
                // authority: the ledger CAS compares against the committed revision; a stale replica would lose the write
                .query_consistent_map::<QualityLedgerRow, _>(
                    "quality_ledger",
                    sql,
                    params!(generation),
                ),
        )
        .await?;
        rows.into_iter()
            .next()
            .map(|row| {
                crate::store::quality_ledger::decode_snapshot(
                    row.owner,
                    row.epoch,
                    row.revision,
                    row.json,
                    row.updated,
                )
            })
            .transpose()
    }

    async fn quality_reserved_intervals(
        &self,
        rendition_id: &str,
    ) -> Result<Vec<crate::playback::continuous_quality::QualityInterval>, StoreError> {
        // authority: eviction may not miss a committed continuous reservation of the media it would delete
        let rows = timeout_store(
            self.session_client()
                .query_consistent_map::<QualityIntervalRow, _>(
                    "quality_reserved_intervals",
                    crate::store::quality_ledger::RESERVED_INTERVALS,
                    params!(rendition_id),
                ),
        )
        .await?;
        crate::store::quality_ledger::decode_reserved_intervals(
            rows.into_iter().map(|row| row.json).collect(),
            rendition_id,
        )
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
        let epoch = i64::try_from(ledger.control_epoch)
            .map_err(|error| StoreError::Task(error.to_string()))?;
        Ok(timeout_store(self.session_client().execute(
            "write_quality_ledger",
            crate::store::quality_ledger::WRITE,
            params!(
                ledger.generation.as_str(),
                owner_node_id,
                epoch,
                expected_revision,
                ledger.attachment.attachment_id.as_str(),
                json,
                now_ms
            ),
        ))
        .await?
            == 1)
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
        let applied = timeout_store(self.session_client().execute(
            "write_terminal_quality_transition",
            crate::store::quality_ledger::TERMINAL_WRITE,
            params!(
                owner_node_id,
                reduced.epoch,
                expected.revision,
                reduced.json,
                now_ms,
                request.generation.as_str(),
                request.attachment.attachment_id.as_str(),
                reduced.previous_json
            ),
        ))
        .await?;
        Ok((applied == 1).then_some(reduced.receipt))
    }

    async fn request_quality_cancellation(
        &self,
        receipt: &crate::store::QualityCancellationReceipt,
    ) -> Result<Option<crate::store::QualityCancellationReceipt>, StoreError> {
        if !receipt.valid_request() {
            return Err(StoreError::Task("invalid quality cancellation".into()));
        }
        let statements = vec![
            (
                crate::store::quality_cancellation::PRUNE_SUPERSEDED_CANCELLATIONS,
                params!(
                    receipt.generation.clone(),
                    receipt.session_id.clone(),
                    receipt.owner_node_id.clone(),
                    receipt.owner_epoch,
                    receipt.created_at_ms,
                    receipt.client_instance_id.clone(),
                    receipt.lifetime_id.clone(),
                    receipt.recipe_revision
                ),
            ),
            (
                crate::store::quality_cancellation::INSERT_CANCELLATION,
                params!(
                    receipt.receipt_key.clone(),
                    receipt.generation.clone(),
                    receipt.session_id.clone(),
                    receipt.owner_node_id.clone(),
                    receipt.owner_epoch,
                    receipt.client_instance_id.clone(),
                    receipt.lifetime_id.clone(),
                    receipt.recipe_revision,
                    receipt.accepted_sequence,
                    receipt.created_at_ms
                ),
            ),
        ];
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        timeout_store(
            self.session_client()
                .txn("request_quality_cancellation", statements),
        )
        .await?
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)?;
        Ok(self
            .quality_cancellation_receipt(&receipt.receipt_key)
            .await?
            .filter(|stored| stored.same_request(receipt)))
    }

    async fn quality_cancellation_receipt(
        &self,
        receipt_key: &str,
    ) -> Result<Option<crate::store::QualityCancellationReceipt>, StoreError> {
        if receipt_key.len() != 64 {
            return Ok(None);
        }
        let sql = format!(
            "SELECT {} FROM quality_cancellation_receipts WHERE receipt_key = $1",
            crate::store::quality_cancellation::CANCELLATION_COLS
        );
        let rows = timeout_store(
            self.session_client()
                // authority: receipt replay must answer from the committed receipt, never a lagging replica
                .query_consistent_map::<QualityCancellationRow, _>(
                    "quality_cancellation_receipt",
                    sql,
                    params!(receipt_key),
                ),
        )
        .await?;
        Ok(rows.into_iter().next().map(|row| row.0))
    }

    async fn settle_quality_cancellation(
        &self,
        receipt_key: &str,
        owner_node_id: &str,
        owner_epoch: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        timeout_store(self.session_client().execute(
            "settle_quality_cancellation",
            crate::store::quality_cancellation::SETTLE_CANCELLATION,
            params!(now_ms, receipt_key, owner_node_id, owner_epoch),
        ))
        .await?;
        Ok(timeout_store(
            self.session_client()
                // authority: settlement must observe the committed staged-child state it is fencing
                .query_consistent_map::<CancellationSettledRow, _>(
                    "settle_quality_cancellation",
                    crate::store::quality_cancellation::CANCELLATION_SETTLED_FOR,
                    params!(receipt_key, owner_node_id, owner_epoch),
                ),
        )
        .await?
        .into_iter()
        .next()
        .is_some_and(|row| row.0 == 1))
    }

    async fn quality_intent_cancelled(
        &self,
        generation: &str,
        client_instance_id: &str,
        lifetime_id: &str,
        recipe_revision: i64,
    ) -> Result<bool, StoreError> {
        // authority: an intent's cancellation must be observed exactly once the cancel is committed
        let rows = timeout_store(self.session_client().query_consistent_map::<QualityCancellationRow, _>("quality_intent_cancelled",
            format!("SELECT {} FROM quality_cancellation_receipts WHERE generation = $1 AND client_instance_id = $2 AND lifetime_id = $3 AND recipe_revision = $4 LIMIT 1", crate::store::quality_cancellation::CANCELLATION_COLS),
            params!(generation, client_instance_id, lifetime_id, recipe_revision))).await?;
        Ok(!rows.is_empty())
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
        let owner_column = LocalSessionSql::load(self).await?.column();
        let lease_resource = format!("session:{}", acknowledgement.incarnation_id);
        self.session_client()
            .txn("record_media_session_terminal_ack", [
                (
                    "INSERT INTO media_session_terminal_acks
                    (incarnation_id, session_id, owner_node_id, owner_epoch,
                     client_instance_id, sequence, request_fingerprint, response_json,
                     expires_at_ms, updated_at_ms)
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10
                   WHERE EXISTS (SELECT 1 FROM media_sessions
                     WHERE incarnation_id = $1 AND session_id = $2
                       AND owner_node_id = $3 AND owner_epoch = $4
                       AND state IN ('active', 'ended'))
                 ON CONFLICT(session_id) DO NOTHING".to_owned(),
                    params!(
                        acknowledgement.incarnation_id.as_str(),
                        acknowledgement.session_id.as_str(),
                        acknowledgement.owner_node_id.as_str(),
                        acknowledgement.owner_epoch,
                        acknowledgement.client_instance_id.as_str(),
                        acknowledgement.sequence,
                        acknowledgement.request_fingerprint.as_str(),
                        acknowledgement.response_json.as_str(),
                        acknowledgement.expires_at_ms,
                        acknowledgement.updated_at_ms
                    ),
                ),
                (
                    "UPDATE media_sessions SET state = 'ended',
                            terminal_reason = COALESCE(terminal_reason, 'deleted'), lease_expires_at_ms = $1,
                            publication_ready_at_ms = 0, updated_at_ms = $1
                      WHERE incarnation_id = $2 AND session_id = $3
                        AND owner_node_id = $4 AND owner_epoch = $5
                        AND state IN ('active', 'ended')
                        AND EXISTS (SELECT 1 FROM media_session_terminal_acks
                          WHERE session_id = $3 AND incarnation_id = $2
                            AND owner_node_id = $4 AND owner_epoch = $5
                            AND client_instance_id = $6 AND sequence = $7
                            AND request_fingerprint = $8 AND response_json = $9
                            AND expires_at_ms = $10 AND updated_at_ms = $1)".to_owned(),
                    params!(
                        acknowledgement.updated_at_ms,
                        acknowledgement.incarnation_id.as_str(),
                        acknowledgement.session_id.as_str(),
                        acknowledgement.owner_node_id.as_str(),
                        acknowledgement.owner_epoch,
                        acknowledgement.client_instance_id.as_str(),
                        acknowledgement.sequence,
                        acknowledgement.request_fingerprint.as_str(),
                        acknowledgement.response_json.as_str(),
                        acknowledgement.expires_at_ms
                    ),
                ),
                (
                    "UPDATE job_leases
                        SET expires_at_ms = CASE
                              WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                            revision = revision + 1, updated_at_ms = $1
                      WHERE resource = $2 AND owner_node_id = $3 AND fence = $4
                        AND revision < 9223372036854775807
                        AND expires_at_ms > $1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $5 AND session_id = $6
                            AND owner_node_id = $3 AND owner_epoch = $4
                            AND state = 'ended' AND updated_at_ms = $1)".to_owned(),
                    params!(
                        acknowledgement.updated_at_ms,
                        lease_resource.as_str(),
                        acknowledgement.owner_node_id.as_str(),
                        acknowledgement.owner_epoch,
                        acknowledgement.incarnation_id.as_str(),
                        acknowledgement.session_id.as_str()
                    ),
                ),
                (
                    format!("DELETE FROM media_playback_pointers
                      WHERE current_incarnation_id = $1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $1 AND session_id = $2
                            AND owner_node_id = $3 AND owner_epoch = $4
                            AND state = 'ended' AND updated_at_ms = $5
                            AND media_sessions.{owner_column} = media_playback_pointers.{owner_column}
                            AND media_sessions.playback_id = media_playback_pointers.playback_id)"),
                    params!(
                        acknowledgement.incarnation_id.as_str(),
                        acknowledgement.session_id.as_str(),
                        acknowledgement.owner_node_id.as_str(),
                        acknowledgement.owner_epoch,
                        acknowledgement.updated_at_ms
                    ),
                ),
                (
                    "DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = $1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $1 AND session_id = $2
                            AND owner_node_id = $3 AND owner_epoch = $4
                            AND state = 'ended' AND updated_at_ms = $5)".to_owned(),
                    params!(
                        acknowledgement.incarnation_id.as_str(),
                        acknowledgement.session_id.as_str(),
                        acknowledgement.owner_node_id.as_str(),
                        acknowledgement.owner_epoch,
                        acknowledgement.updated_at_ms
                    ),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let stored = self
            .session_client()
            .query_consistent_map::<TerminalAckRow, _>(
                "record_media_session_terminal_ack",
                "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                        client_instance_id, sequence, request_fingerprint, response_json,
                        expires_at_ms, updated_at_ms
                   FROM media_session_terminal_acks WHERE session_id = $1",
                params!(acknowledgement.session_id.as_str()),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0);
        let ended = route_by(
            "record_media_session_terminal_ack",
            self,
            "session_id",
            &acknowledgement.session_id,
        )
        .await?
        .is_some_and(|route| {
            route.incarnation_id == acknowledgement.incarnation_id
                && route.owner_node_id == acknowledgement.owner_node_id
                && route.owner_epoch == acknowledgement.owner_epoch
                && route.state == "ended"
                && route.updated_at_ms == acknowledgement.updated_at_ms
        });
        Ok(stored.as_ref() == Some(acknowledgement) && ended)
    }

    async fn media_session_terminal_ack(
        &self,
        session_id: &str,
        now_ms: i64,
    ) -> Result<Option<MediaSessionTerminalAck>, StoreError> {
        if !valid_uuid(session_id) || now_ms <= 0 {
            return Ok(None);
        }
        Ok(self
            .session_client()
            .query_consistent_map::<TerminalAckRow, _>(
                "media_session_terminal_ack",
                "SELECT incarnation_id, session_id, owner_node_id, owner_epoch,
                        client_instance_id, sequence, request_fingerprint, response_json,
                        expires_at_ms, updated_at_ms
                   FROM media_session_terminal_acks
                  WHERE session_id = $1 AND expires_at_ms > $2",
                params!(session_id, now_ms),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.0))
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
        let route_cols = "__PLURX_ROUTE_PROJECTION__";
        let owner_column = LocalSessionSql::load(self).await?.column();
        // The switch pair is read by this statement, on the leader, rather
        // than trusted from the caller: a node whose replica has not applied
        // a disable saved elsewhere still holds "on", and this is the read it
        // must pass before it spends an offer or a spawn on any route.
        let sql = format!(
            "SELECT page.*, gate.takeover_enabled,
                page.incarnation_id IS NOT NULL AS has_route FROM
              (SELECT EXISTS (SELECT 1 FROM settings WHERE key = $1 AND value = '1')
                  AND EXISTS (SELECT 1 FROM settings WHERE key = $2 AND value = '1')
                  AS takeover_enabled) gate
              LEFT JOIN (SELECT {route_cols} FROM media_sessions
              WHERE state = 'active' AND lease_expires_at_ms <= $3
                AND publication_ready_at_ms != $4
                -- A draining predecessor is not work to inherit; the sweep
                -- ends it. See the SQLite twin.
                AND drain_deadline_ms IS NULL
                AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                  WHERE request.{owner_column} = media_sessions.{owner_column}
                    AND request.incarnation_id = media_sessions.incarnation_id
                    AND request.state = 'starting'
                    AND media_sessions.publication_ready_at_ms = 0
                    AND request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)
                AND ($5 = 0 OR lease_expires_at_ms > $6
                  OR (lease_expires_at_ms = $6 AND incarnation_id > $7))
              ORDER BY lease_expires_at_ms, incarnation_id LIMIT $8) page
              ON gate.takeover_enabled
              ORDER BY page.lease_expires_at_ms, page.incarnation_id"
        );
        validate_sql(&sql)?;
        let rows = self
            .session_client()
            .query_consistent_map::<TakeoverInventoryRow, _>(
                "expired_media_sessions",
                sql,
                params!(
                    crate::store::keys::CLUSTER_MEDIA_POOL_ENABLED,
                    crate::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
                    now_ms,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                    has_cursor,
                    after_lease_expires_at_ms,
                    after_incarnation_id,
                    limit
                ),
            )
            .await?;
        let mut enabled = false;
        let mut routes = Vec::new();
        for row in rows {
            enabled = row.enabled?;
            if let Some(route) = row.route {
                routes.push(route?);
            }
        }
        Ok(if enabled {
            crate::domain::TakeoverInventory::Expired(routes)
        } else {
            crate::domain::TakeoverInventory::Disabled
        })
    }

    async fn claim_media_session_takeover(
        &self,
        takeover: &MediaSessionTakeover,
    ) -> Result<Option<MediaSessionRoute>, StoreError> {
        validate_takeover(takeover)?;
        let layout = LocalSessionSql::load(self).await?;
        let owner_column = layout.column();
        let live_local = layout.live_local_user("media_sessions");
        let live_local_route = layout.live_local_user("route");
        let lease_resource = format!("session:{}", takeover.incarnation_id);
        let next_epoch = takeover.expected_owner_epoch.saturating_add(1);
        let removed_owner_key = removed_job_owner_key(&takeover.next_owner_node_id);
        let changed = self
            .session_client()
            .txn("claim_media_session_takeover", [
                (
                    format!("UPDATE job_leases
                        SET owner_node_id = $1, fence = $2, revision = revision + 1,
                            expires_at_ms = $3, updated_at_ms = $4
                      WHERE resource = $5 AND owner_node_id = $6 AND fence = $7
                        AND expires_at_ms <= $4
                        AND fence < 9223372036854775807
                        AND revision < 9223372036854775807
                        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $8)
                        AND expires_at_ms = (SELECT lease_expires_at_ms
                          FROM media_sessions WHERE incarnation_id = $9
                            AND owner_node_id = $6 AND owner_epoch = $7
                            AND state = 'active' AND lease_expires_at_ms <= $4
                            {live_local}
                            AND publication_ready_at_ms != $10
                            AND drain_deadline_ms IS NULL
                            AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                              WHERE request.{owner_column} = media_sessions.{owner_column}
                                AND request.incarnation_id = media_sessions.incarnation_id
                                AND request.state = 'starting'
                                AND media_sessions.publication_ready_at_ms = 0
                                AND request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)
                            AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                              WHERE request.{owner_column} = media_sessions.{owner_column}
                                AND request.incarnation_id = media_sessions.incarnation_id
                                AND request.state = 'starting'
                                AND (request.owner_node_id IS NULL
                                  OR request.owner_node_id != $6))
                            AND (SELECT COUNT(*) FROM media_session_requests request
                              WHERE request.{owner_column} = media_sessions.{owner_column}
                                AND request.incarnation_id = media_sessions.incarnation_id
                                AND request.state = 'starting') <= 1
                            AND discontinuity_sequence < 9223372036854775807)"),
                    params!(
                        takeover.next_owner_node_id.as_str(),
                        next_epoch,
                        takeover.lease_expires_at_ms,
                        takeover.now_ms,
                        lease_resource.as_str(),
                        takeover.expected_owner_node_id.as_str(),
                        takeover.expected_owner_epoch,
                        removed_owner_key.as_str(),
                        takeover.incarnation_id.as_str(),
                        MEDIA_SESSION_PUBLICATION_BLOCKED
                    ),
                ),
                (
                    format!("UPDATE media_sessions
                        SET owner_node_id = $1, owner_epoch = $2,
                            lease_expires_at_ms = $3,
                            discontinuity_sequence = discontinuity_sequence + 1,
                            updated_at_ms = $4
                      WHERE incarnation_id = $5 AND owner_node_id = $6 AND owner_epoch = $7
                        AND state = 'active' AND lease_expires_at_ms <= $4
                            {live_local}
                        AND publication_ready_at_ms != $8
                        AND drain_deadline_ms IS NULL
                        AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting'
                            AND media_sessions.publication_ready_at_ms = 0
                            AND request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)
                        AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting'
                            AND (request.owner_node_id IS NULL
                              OR request.owner_node_id != $6))
                        AND (SELECT COUNT(*) FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting') <= 1
                        AND discontinuity_sequence < 9223372036854775807
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $9 AND owner_node_id = $1 AND fence = $2
                            AND expires_at_ms = $3 AND updated_at_ms = $4)"),
                    params!(
                        takeover.next_owner_node_id.as_str(),
                        next_epoch,
                        takeover.lease_expires_at_ms,
                        takeover.now_ms,
                        takeover.incarnation_id.as_str(),
                        takeover.expected_owner_node_id.as_str(),
                        takeover.expected_owner_epoch,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                        lease_resource.as_str()
                    ),
                ),
                (
                    format!("UPDATE media_session_requests
                        SET owner_node_id = $1, updated_at_ms = $2
                      WHERE incarnation_id = $3 AND owner_node_id = $4
                        AND state = 'starting'
                        AND EXISTS (SELECT 1 FROM media_sessions route
                          WHERE route.incarnation_id = $3
                            AND route.{owner_column} = media_session_requests.{owner_column}
                            AND route.request_fingerprint = media_session_requests.request_fingerprint
                            AND route.playback_id = media_session_requests.playback_id
                            AND route.owner_node_id = $1 AND route.owner_epoch = $5
                            {live_local_route}
                            AND route.lease_expires_at_ms = $6 AND route.updated_at_ms = $2)"),
                    params!(
                        takeover.next_owner_node_id.as_str(),
                        takeover.now_ms,
                        takeover.incarnation_id.as_str(),
                        takeover.expected_owner_node_id.as_str(),
                        next_epoch,
                        takeover.lease_expires_at_ms
                    ),
                ),
                (
                    format!("DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = $1
                        AND consumer_epoch = $2
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $1 AND owner_node_id = $3
                            AND owner_epoch = $4 AND state = 'active'
                            {live_local})"),
                    params!(
                        takeover.incarnation_id.as_str(),
                        takeover.expected_owner_epoch,
                        takeover.next_owner_node_id.as_str(),
                        next_epoch
                    ),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if changed.len() != 4
            || changed.first().copied() != Some(1)
            || changed.get(1).copied() != Some(1)
            || changed.get(2).copied().is_some_and(|count| count > 1)
        {
            return Ok(None);
        }
        let route = route_by(
            "claim_media_session_takeover",
            self,
            "incarnation_id",
            &takeover.incarnation_id,
        )
        .await?;
        Ok(route.filter(|route| {
            route.owner_node_id == takeover.next_owner_node_id
                && route.owner_epoch == next_epoch
                && route.lease_expires_at_ms == takeover.lease_expires_at_ms
                && route.updated_at_ms == takeover.now_ms
        }))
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
        let route = route_by(
            "end_media_session_if_owner",
            self,
            "incarnation_id",
            &end.incarnation_id,
        )
        .await?;
        let Some(route) = route else {
            return Ok(None);
        };
        if route.session_id != end.session_id
            || route.owner_node_id != end.expected_owner_node_id
            || route.owner_epoch != end.expected_owner_epoch
        {
            return Ok(None);
        }
        if route.state != "active" && route.state != "ended" {
            return Ok(None);
        }
        let key_expression = LocalSessionSql::load(self).await?.key_expression();
        let owner_key = route.principal.owner_key();
        let lease_resource = format!("session:{}", end.incarnation_id);
        let changed = self
            .session_client()
            .txn("end_media_session_if_owner", [
                (
                    format!("UPDATE media_sessions SET state = 'ended', terminal_reason = $1, lease_expires_at_ms = $2,
                            publication_ready_at_ms = $3, updated_at_ms = $2
                      WHERE incarnation_id = $4 AND session_id = $5
                        AND owner_node_id = $6 AND owner_epoch = $7
                        AND lease_expires_at_ms = $8 AND state = 'active' AND {key_expression} = $9"),
                    params!(
                        end.terminal_reason.as_str(),
                        end.now_ms,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                        end.incarnation_id.as_str(),
                        end.session_id.as_str(),
                        end.expected_owner_node_id.as_str(),
                        end.expected_owner_epoch,
                        end.expected_lease_expires_at_ms,
                        owner_key.as_str()
                    ),
                ),
                (
                    format!("UPDATE job_leases
                        SET expires_at_ms = CASE
                              WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                            revision = revision + 1, updated_at_ms = $1
                      WHERE resource = $2 AND owner_node_id = $3 AND fence = $4
                        AND revision < 9223372036854775807
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $5 AND session_id = $6
                            AND owner_node_id = $3 AND owner_epoch = $4
                            AND state = 'ended' AND {key_expression} = $7)"),
                    params!(
                        end.now_ms,
                        lease_resource.as_str(),
                        end.expected_owner_node_id.as_str(),
                        end.expected_owner_epoch,
                        end.incarnation_id.as_str(),
                        end.session_id.as_str(),
                        owner_key.as_str()
                    ),
                ),
                (
                    format!("DELETE FROM media_playback_pointers
                      WHERE {key_expression} = $1 AND playback_id = $2 AND current_incarnation_id = $3
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $3 AND session_id = $4
                            AND owner_node_id = $5 AND owner_epoch = $6
                            AND state = 'ended' AND {key_expression} = $1)"),
                    params!(
                        owner_key.as_str(),
                        route.playback_id.as_str(),
                        end.incarnation_id.as_str(),
                        end.session_id.as_str(),
                        end.expected_owner_node_id.as_str(),
                        end.expected_owner_epoch
                    ),
                ),
                (
                    format!("DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = $1
                        AND consumer_epoch = $2
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $1 AND session_id = $3
                            AND owner_node_id = $4 AND owner_epoch = $2
                            AND state = 'ended' AND {key_expression} = $5)"),
                    params!(
                        end.incarnation_id.as_str(),
                        end.expected_owner_epoch,
                        end.session_id.as_str(),
                        end.expected_owner_node_id.as_str(),
                        owner_key.as_str()
                    ),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        // `0` is the idempotent already-ended case (or a lost ownership
        // race). The exact post-transaction read below distinguishes them;
        // cleanup statements intentionally run in both backend implementations.
        let _ended_now = changed.first().copied() == Some(1);
        Ok(route_by(
            "end_media_session_if_owner",
            self,
            "incarnation_id",
            &end.incarnation_id,
        )
        .await?
        .filter(|settled| {
            settled.principal == route.principal
                && settled.session_id == end.session_id
                && settled.owner_node_id == end.expected_owner_node_id
                && settled.owner_epoch == end.expected_owner_epoch
                && settled.state == "ended"
        }))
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
        let route = route_by("end_media_session", self, "session_id", session_id).await?;
        let Some(route) = route else {
            return Ok(None);
        };
        let key_expression = LocalSessionSql::load(self).await?.key_expression();
        let owner_key = route.principal.owner_key();
        let lease_resource = format!("session:{}", route.incarnation_id);
        // The route read above is outside this transaction, so a takeover may
        // commit between the two and move ownership to a different node at a
        // higher fence. Every dependent statement therefore reads the owner
        // and epoch back out of `media_sessions` inside the transaction
        // instead of trusting that snapshot: otherwise ending a session that
        // has just been taken over clamps a lease nobody holds, leaves the
        // successor's cache pin behind, and hands the caller a route naming
        // the dead node — so the abort is sent to a host that is gone while
        // the replacement encoder keeps running.
        self.session_client()
            .txn("end_media_session", [
                (
                    format!("UPDATE media_sessions SET state = 'ended', terminal_reason = $1,
                            lease_expires_at_ms = $2, publication_ready_at_ms = $3,
                            updated_at_ms = $2
                      WHERE incarnation_id = $4 AND state != 'ended' AND {key_expression} = $5"),
                    params!(
                        terminal_reason,
                        now_ms,
                        MEDIA_SESSION_PUBLICATION_BLOCKED,
                        route.incarnation_id.as_str(),
                        owner_key.as_str()
                    ),
                ),
                (
                    format!("UPDATE job_leases
                        SET expires_at_ms = CASE
                              WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                            revision = revision + 1, updated_at_ms = $1
                      WHERE resource = $2
                        AND revision < 9223372036854775807
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $3 AND state = 'ended'
                            AND media_sessions.owner_node_id = job_leases.owner_node_id
                            AND media_sessions.owner_epoch = job_leases.fence
                            AND {key_expression} = $4)"),
                    params!(
                        now_ms,
                        lease_resource.as_str(),
                        route.incarnation_id.as_str(),
                        owner_key.as_str()
                    ),
                ),
                (
                    format!("DELETE FROM media_playback_pointers
                      WHERE {key_expression} = $1 AND playback_id = $2 AND current_incarnation_id = $3
                        AND EXISTS (SELECT 1 FROM media_sessions WHERE incarnation_id = $3
                          AND state = 'ended' AND {key_expression} = $1)"),
                    params!(owner_key.as_str(), route.playback_id.as_str(), route.incarnation_id.as_str()),
                ),
                (
                    // Every epoch's pin, not just the epoch the pre-read saw:
                    // the incarnation is over, so no generation of it may keep
                    // a shared-cache root alive.
                    format!("DELETE FROM cache_consumer_pins
                      WHERE consumer_kind = 'media_session' AND consumer_id = $1
                        AND EXISTS (SELECT 1 FROM media_sessions
                          WHERE incarnation_id = $1 AND state = 'ended' AND {key_expression} = $2)"),
                    params!(route.incarnation_id.as_str(), owner_key.as_str()),
                ),
            ])
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        // Report what the caller must act on — the owner as of the end, not as
        // of the pre-read. `stop_owned_session` picks local teardown or a peer
        // abort from this field.
        Ok(route_by(
            "end_media_session",
            self,
            "incarnation_id",
            &route.incarnation_id,
        )
        .await?
        .filter(|settled| settled.principal == route.principal)
        .or(Some(route)))
    }

    async fn maintain_media_sessions(&self, now_ms: i64) -> Result<(), StoreError> {
        let owner_column = LocalSessionSql::load(self).await?.column();
        // The adaptive attempt tables are permanent once installed, so only a
        // process that has not yet seen them asks the committed catalogue.
        // Every reopen runs this maintenance; without the cache each one paid
        // a leader round trip for a fact that cannot change back.
        let seen = &self.adaptive_attempt_tables_seen;
        let adaptive = seen.load(std::sync::atomic::Ordering::Acquire)
            || !self
                .client()
                // authority: choose maintenance predicates from the committed attempt schema.
                .query_consistent_map::<OwnedHintRow, _>(
                    "maintain_media_sessions",
                    "SELECT 1 FROM sqlite_master
                      WHERE type='table' AND name='media_resource_requests'",
                    params!(),
                )
                .await?
                .is_empty();
        if adaptive {
            seen.store(true, std::sync::atomic::Ordering::Release);
        }
        let adaptive_layout = match session_layout(self, true).await? {
            SessionLayout::Legacy => attempt_schema::Layout::Legacy,
            SessionLayout::Principal => attempt_schema::Layout::Principal,
        };
        let ordinary_request = attempt_schema::ordinary_request_filter(
            adaptive_layout,
            "media_session_requests",
            adaptive,
        );
        let ordinary_request_alias =
            attempt_schema::ordinary_request_filter(adaptive_layout, "request", adaptive);
        let ordinary_route = attempt_schema::ordinary_route_filter("media_sessions", adaptive);
        let ordinary_route_alias = attempt_schema::ordinary_route_filter("session", adaptive);
        let source_layout = adaptive_layout == attempt_schema::Layout::Principal;
        let unheld_request = crate::store::sharing_source_sessions::unheld_filter(
            "media_session_requests",
            source_layout,
        );
        let unheld_request_alias =
            crate::store::sharing_source_sessions::unheld_filter("request", source_layout);
        let unheld_route =
            crate::store::sharing_source_sessions::unheld_filter("media_sessions", source_layout);
        let ordinary_lease = attempt_schema::ordinary_lease_filter("lease", adaptive);
        let authority_guard = if adaptive {
            attempt_schema::ready_guard_for(
                adaptive_layout,
                attempt_schema::OutageFence::Replicated,
            )
        } else {
            attempt_schema::absent_guard().to_owned()
        };
        let failed_cutoff = now_ms.saturating_sub(FAILED_RETENTION_MS);
        let retained_cutoff = now_ms.saturating_sub(RESOLVED_RETENTION_MS);
        let retire_before = now_ms.saturating_sub(TAKEOVER_RECOVERY_MS);
        // A Hiqlite transaction is a replicated Raft proposal even when all
        // statements affect zero rows. Keep idle clusters out of the write
        // log by proving that at least one bounded cleanup has work first.
        let pending = self
            .session_client()
            .query_consistent_map::<PendingMaintenanceRow, _>("maintain_media_sessions",
                format!(
                    "WITH due AS (
                        SELECT EXISTS (
                            SELECT 1 FROM media_sessions
                            WHERE state = 'active' AND lease_expires_at_ms <= $1
                        ) OR EXISTS (
                            SELECT 1 FROM media_sessions
                            WHERE state = 'active' AND drain_deadline_ms <= $2
                        ) OR EXISTS (
                            SELECT 1 FROM media_session_preparations staged
                            JOIN media_sessions session
                              ON session.incarnation_id = staged.staged_incarnation_id
                              AND session.{owner_column} = staged.{owner_column}
                              AND session.playback_id = staged.playback_id
                            WHERE staged.deadline_ms <= $2
                        ) AS retire_sessions
                    )
                    SELECT retire_sessions FROM due WHERE retire_sessions
                    OR EXISTS (SELECT 1 FROM job_leases lease
                      JOIN media_sessions session
                        ON lease.resource = 'session:' || session.incarnation_id
                      WHERE session.state = 'ended' AND session.lease_expires_at_ms <= $2
                        AND lease.expires_at_ms > $2
                        AND lease.revision < 9223372036854775807)
                    OR EXISTS (SELECT 1 FROM media_playback_pointers pointer
                      LEFT JOIN media_sessions session
                        ON session.incarnation_id = pointer.current_incarnation_id
                        AND session.{owner_column} = pointer.{owner_column}
                        AND session.playback_id = pointer.playback_id
                      WHERE session.incarnation_id IS NULL OR session.state != 'active'
                        OR session.lease_expires_at_ms <= $1)
                    OR EXISTS (SELECT 1 FROM media_session_preparations preparation
                      LEFT JOIN media_sessions session
                        ON session.incarnation_id = preparation.staged_incarnation_id
                        AND session.{owner_column} = preparation.{owner_column}
                        AND session.playback_id = preparation.playback_id
                      WHERE session.incarnation_id IS NULL OR session.state != 'active')
                    OR EXISTS (SELECT 1 FROM media_session_requests
                      WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'starting' AND claim_expires_at_ms <= $2)
                    OR EXISTS (SELECT 1 FROM media_session_requests
                      WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'failed' AND updated_at_ms < $3)
                    OR EXISTS (SELECT 1 FROM media_session_requests request
                      WHERE {ordinary_request_alias} AND {unheld_request_alias} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=request.incarnation_id) AND request.state = 'resolved' AND request.updated_at_ms < $4
                        AND NOT EXISTS (SELECT 1 FROM media_sessions session
                          WHERE session.incarnation_id = request.incarnation_id
                            AND session.{owner_column} = request.{owner_column}
                            AND session.playback_id = request.playback_id
                            AND session.state = 'active'
                            AND session.lease_expires_at_ms > $2))
                    OR EXISTS (SELECT 1 FROM media_sessions
                      WHERE {ordinary_route} AND {unheld_route} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_sessions.incarnation_id) AND state = 'ended' AND updated_at_ms < $4)
                    OR EXISTS (SELECT 1 FROM quality_cancellation_receipts receipt
                      WHERE receipt.updated_at_ms < $5 AND NOT EXISTS (SELECT 1 FROM media_sessions parent
                        WHERE parent.incarnation_id = receipt.generation AND parent.state = 'active'))
                    OR EXISTS (SELECT 1 FROM continuous_quality_ledgers ledger
                      WHERE ledger.updated_at_ms < $6 AND NOT EXISTS (SELECT 1 FROM media_sessions parent
                        WHERE parent.incarnation_id = ledger.generation AND parent.state = 'active'))
                    OR EXISTS (SELECT 1 FROM quality_preparation_owners owner
                      WHERE NOT EXISTS (SELECT 1 FROM media_sessions child
                        WHERE child.incarnation_id = owner.staged_incarnation_id))
                    OR EXISTS (SELECT 1 FROM media_session_terminal_acks acknowledgement
                      WHERE acknowledgement.expires_at_ms <= $2
                         OR NOT EXISTS (SELECT 1 FROM media_sessions session
                              WHERE session.session_id = acknowledgement.session_id
                                AND session.incarnation_id = acknowledgement.incarnation_id))
                    OR EXISTS (SELECT 1 FROM job_leases lease
                      WHERE {ordinary_lease} AND lease.resource LIKE 'session:%' AND lease.updated_at_ms < $4
                        AND NOT EXISTS (SELECT 1 FROM media_sessions session
                          WHERE session.incarnation_id = CAST(substr(CAST(lease.resource AS BLOB), length(CAST('session:' AS BLOB)) + 1) AS TEXT)
                            AND lease.resource = 'session:' || session.incarnation_id))"
                ),
                params!(retire_before, now_ms, failed_cutoff, retained_cutoff, now_ms.saturating_sub(60_000),
                    now_ms.saturating_sub(crate::playback::continuous_quality::QUALITY_RECEIPT_HORIZON_MS)),
            )
            .await?
            .into_iter()
            .next();
        let Some(pending) = pending else {
            return Ok(());
        };
        let mut statements = vec![(
            format!(
                "INSERT INTO sharing_source_dispatch_guard SELECT 1,0 WHERE NOT({authority_guard})"
            ),
            params!(),
        )];
        if pending.retire_sessions {
            // Compile the retirement trigger graph once per transaction. Each
            // pass keeps its own limit and excludes rows an earlier pass ends.
            // The consistent read only avoids preparing an idle update. All
            // ownership and deadline predicates run again at apply time.
            statements.push((
                format!("WITH staged AS MATERIALIZED (
                    SELECT staged.staged_incarnation_id AS incarnation_id
                    FROM media_session_preparations staged
                    JOIN media_sessions session
                      ON session.incarnation_id = staged.staged_incarnation_id
                      AND session.{owner_column} = staged.{owner_column}
                      AND session.playback_id = staged.playback_id
                    WHERE staged.deadline_ms <= $1
                    ORDER BY staged.deadline_ms, staged.staged_incarnation_id LIMIT $2
                  ), draining AS MATERIALIZED (
                    SELECT incarnation_id FROM media_sessions
                    WHERE state = 'active' AND drain_deadline_ms <= $1
                      AND incarnation_id NOT IN (SELECT incarnation_id FROM staged)
                    ORDER BY drain_deadline_ms, incarnation_id LIMIT $2
                  ), expired AS MATERIALIZED (
                    SELECT incarnation_id FROM media_sessions
                    WHERE state = 'active' AND lease_expires_at_ms <= $3
                      AND incarnation_id NOT IN (SELECT incarnation_id FROM staged)
                      AND incarnation_id NOT IN (SELECT incarnation_id FROM draining)
                    ORDER BY lease_expires_at_ms, incarnation_id LIMIT $2
                  )
                  UPDATE media_sessions SET state = 'ended',
                    terminal_reason = CASE WHEN incarnation_id IN (SELECT incarnation_id FROM draining)
                        THEN 'superseded' ELSE 'replaced' END,
                    lease_expires_at_ms = $1, publication_ready_at_ms = $4, updated_at_ms = $1
                  WHERE incarnation_id IN (
                    SELECT incarnation_id FROM staged UNION ALL
                    SELECT incarnation_id FROM draining UNION ALL
                    SELECT incarnation_id FROM expired)"),
                params!(
                    now_ms,
                    MAINTENANCE_BATCH,
                    retire_before,
                    MEDIA_SESSION_PUBLICATION_BLOCKED
                ),
            ));
        }
        statements.extend([
            (
                "DELETE FROM cache_consumer_pins
                  WHERE consumer_kind = 'media_session'
                    AND consumer_id IN (
                      SELECT incarnation_id FROM media_sessions
                       WHERE state = 'ended' AND lease_expires_at_ms <= $1
                       ORDER BY updated_at_ms, incarnation_id LIMIT $2)".to_owned(),
                params!(now_ms, MAINTENANCE_BATCH),
            ),
            (
                "UPDATE job_leases
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < $1 THEN expires_at_ms ELSE $1 END,
                        revision = revision + 1, updated_at_ms = $1
                  WHERE revision < 9223372036854775807
                    AND expires_at_ms > $1
                    AND resource IN (
                      SELECT 'session:' || session.incarnation_id
                        FROM media_sessions session
                        JOIN job_leases lease
                          ON lease.resource = 'session:' || session.incarnation_id
                       WHERE session.state = 'ended'
                         AND session.lease_expires_at_ms <= $1
                         AND lease.expires_at_ms > $1
                       ORDER BY session.updated_at_ms, session.incarnation_id LIMIT $2)".to_owned(),
                params!(now_ms, MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM media_playback_pointers WHERE rowid IN (
                   SELECT pointer.rowid FROM media_playback_pointers pointer
                   LEFT JOIN media_sessions session
                     ON session.incarnation_id = pointer.current_incarnation_id
                        AND session.{owner_column} = pointer.{owner_column}
                        AND session.playback_id = pointer.playback_id
                  WHERE session.incarnation_id IS NULL OR session.state != 'active'
                     OR session.lease_expires_at_ms <= $1
                  ORDER BY pointer.updated_at_ms, pointer.rowid LIMIT $2)"),
                params!(retire_before, MAINTENANCE_BATCH),
            ),
            (
                // The ledger's own reaper, and the reason the preparation
                // deadline can be a single clock. The retirement sweep above
                // already ended any staged row past its deadline — a staged
                // row is `active`, so it is in that sweep like any other — and
                // this clears the ledger entry it left behind. Without it a
                // dead owner's preparation holds the one-per-playback slot
                // forever and refuses every future prepare for that player.
                //
                // Keyed on the successor's state, never on the deadline, so it
                // can never race a live preparation whose owner is renewing.
                format!("DELETE FROM media_session_preparations WHERE rowid IN (
                   SELECT preparation.rowid FROM media_session_preparations preparation
                   LEFT JOIN media_sessions session
                     ON session.incarnation_id = preparation.staged_incarnation_id
                        AND session.{owner_column} = preparation.{owner_column}
                        AND session.playback_id = preparation.playback_id
                  WHERE session.incarnation_id IS NULL OR session.state != 'active'
                  ORDER BY preparation.updated_at_ms, preparation.rowid LIMIT $1)"),
                params!(MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT rowid FROM media_session_requests
                    WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'starting' AND claim_expires_at_ms <= $1
                    ORDER BY claim_expires_at_ms, rowid LIMIT $2)"),
                params!(now_ms, MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT rowid FROM media_session_requests
                    WHERE {ordinary_request} AND {unheld_request} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_session_requests.incarnation_id) AND state = 'failed' AND updated_at_ms < $1
                    ORDER BY updated_at_ms, rowid LIMIT $2)"),
                params!(failed_cutoff, MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM media_session_requests WHERE rowid IN (
                   SELECT request.rowid FROM media_session_requests request
                    WHERE {ordinary_request_alias} AND {unheld_request_alias} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=request.incarnation_id) AND request.state = 'resolved' AND request.updated_at_ms < $1
                      AND NOT EXISTS (SELECT 1 FROM media_sessions session
                        WHERE session.incarnation_id = request.incarnation_id
                            AND session.{owner_column} = request.{owner_column}
                            AND session.playback_id = request.playback_id
                          AND session.state = 'active' AND session.lease_expires_at_ms > $2)
                    ORDER BY request.updated_at_ms, request.rowid LIMIT $3)"),
                params!(retained_cutoff, now_ms, MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM job_leases WHERE rowid IN (
                   SELECT lease.rowid FROM job_leases lease
                   JOIN media_sessions session
                     ON lease.resource = 'session:' || session.incarnation_id
                    WHERE {ordinary_route_alias} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=session.incarnation_id) AND session.state = 'ended' AND session.updated_at_ms < $1
                    ORDER BY session.updated_at_ms, lease.rowid LIMIT $2)"),
                params!(retained_cutoff, MAINTENANCE_BATCH),
            ),
            (
                "DELETE FROM media_session_terminal_acks WHERE rowid IN (
                   SELECT acknowledgement.rowid FROM media_session_terminal_acks acknowledgement
                    WHERE acknowledgement.expires_at_ms <= $1
                       OR NOT EXISTS (SELECT 1 FROM media_sessions session
                            WHERE session.session_id = acknowledgement.session_id
                              AND session.incarnation_id = acknowledgement.incarnation_id)
                    ORDER BY acknowledgement.expires_at_ms, acknowledgement.rowid LIMIT $2)".to_owned(),
                params!(now_ms, MAINTENANCE_BATCH),
            ),
            (
                "DELETE FROM continuous_quality_ledgers WHERE generation IN (
                    SELECT ledger.generation FROM continuous_quality_ledgers ledger
                    WHERE ledger.updated_at_ms < $1 AND NOT EXISTS (SELECT 1 FROM media_sessions parent
                        WHERE parent.incarnation_id = ledger.generation AND parent.state = 'active')
                    ORDER BY ledger.updated_at_ms, ledger.generation LIMIT $2)".to_owned(),
                params!(now_ms.saturating_sub(crate::playback::continuous_quality::QUALITY_RECEIPT_HORIZON_MS),MAINTENANCE_BATCH),
            ),
            (
                "DELETE FROM quality_preparation_owners WHERE staged_incarnation_id IN (
                    SELECT owner.staged_incarnation_id FROM quality_preparation_owners owner
                    WHERE NOT EXISTS (SELECT 1 FROM media_sessions session WHERE session.incarnation_id = owner.staged_incarnation_id)
                    LIMIT $1)".to_owned(), params!(MAINTENANCE_BATCH),
            ),
            (
                "DELETE FROM quality_cancellation_receipts WHERE receipt_key IN (
                    SELECT receipt.receipt_key FROM quality_cancellation_receipts receipt
                    WHERE receipt.updated_at_ms < $1 AND NOT EXISTS (SELECT 1 FROM media_sessions session
                        WHERE session.incarnation_id = receipt.generation AND session.state = 'active')
                    ORDER BY receipt.updated_at_ms, receipt.receipt_key LIMIT $2)".to_owned(),
                params!(now_ms.saturating_sub(60_000), MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM media_sessions WHERE rowid IN (
                   SELECT rowid FROM media_sessions
                    WHERE {ordinary_route} AND {unheld_route} AND NOT EXISTS(SELECT 1 FROM sharing_relay_upstream b WHERE b.incarnation_id=media_sessions.incarnation_id) AND state = 'ended' AND updated_at_ms < $1
                    ORDER BY updated_at_ms, rowid LIMIT $2)"),
                params!(retained_cutoff, MAINTENANCE_BATCH),
            ),
            (
                format!("DELETE FROM job_leases WHERE rowid IN (
                   SELECT lease.rowid FROM job_leases lease
                    WHERE {ordinary_lease} AND lease.resource LIKE 'session:%' AND lease.updated_at_ms < $1
                      AND NOT EXISTS (SELECT 1 FROM media_sessions session
                        WHERE session.incarnation_id = CAST(substr(CAST(lease.resource AS BLOB), length(CAST('session:' AS BLOB)) + 1) AS TEXT)
                          AND lease.resource = 'session:' || session.incarnation_id)
                    ORDER BY lease.updated_at_ms, lease.rowid LIMIT $2)"),
                params!(retained_cutoff, MAINTENANCE_BATCH),
            ),
        ]);
        self.session_client()
            .txn("maintain_media_sessions", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(())
    }

    async fn owned_media_sessions(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<Vec<OwnedMediaSessionLease>, StoreError> {
        if owner_node_id.is_empty() || owner_node_id.len() > 256 {
            return Err(StoreError::Task("invalid media-session owner".to_owned()));
        }
        let layout = LocalSessionSql::load(self).await?;
        let local_inventory = layout.live_local_user("media_sessions");
        let principal_cols = layout.projection();
        let owner_column = layout.column();
        self.session_client()
            .query_consistent_map::<OwnedLeaseRow, _>(
                "owned_media_sessions",
                format!(
                    "SELECT incarnation_id, session_id, owner_epoch, lease_expires_at_ms,
                        drain_deadline_ms, {principal_cols}
                   FROM media_sessions
                  WHERE owner_node_id = $1 AND state = 'active' {local_inventory}
                    AND lease_expires_at_ms > $2
                    AND (publication_ready_at_ms != $3 OR EXISTS (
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
                        AND (media_sessions.publication_ready_at_ms = $3
                          OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms))
                  ORDER BY updated_at_ms, incarnation_id LIMIT $4"
                ),
                params!(
                    owner_node_id,
                    now_ms,
                    MEDIA_SESSION_PUBLICATION_BLOCKED,
                    MAX_OWNED
                ),
            )
            .await?
            .into_iter()
            .map(|row| row.0)
            .collect()
    }

    async fn owned_media_sessions_hint(
        &self,
        owner_node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if owner_node_id.is_empty() || owner_node_id.len() > 256 {
            return Err(StoreError::Task("invalid media-session owner".to_owned()));
        }
        // `query_map` reads this node's replica: no leader round trip and no
        // proposal. Every row `owned_media_sessions` returns is active, owned
        // here and unexpired, so this predicate holds for each of them; see
        // the trait method for why a stale answer is safe.
        let rows = self
            .client()
            .query_map::<OwnedHintRow, _>(
                "owned_media_sessions_hint",
                "SELECT 1 AS owned FROM media_sessions \
                 WHERE owner_node_id = $1 AND state = 'active' \
                   AND lease_expires_at_ms > $2 LIMIT 1",
                params!(owner_node_id, now_ms),
            )
            .await
            .map_err(database_error)?;
        Ok(!rows.is_empty())
    }

    async fn reserve_producer_recovery(
        &self,
        request: &crate::domain::ProducerRecoveryRequest,
        now_ms: i64,
    ) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
        let request = crate::store::validated_recovery_request(request)?;
        let restriction = crate::store::encoded_recovery_restriction(&request)?;
        let failed_producer_attempt =
            crate::store::checked_recovery_counter(request.failed_producer_attempt)?;
        let decision_sequence = crate::store::checked_recovery_counter(request.decision_sequence)?;
        // `ON CONFLICT … DO NOTHING` rather than `INSERT OR IGNORE`, matching
        // the single-node twin: IGNORE also suppresses `CHECK` and `NOT NULL`
        // violations, so a row the schema rejected would read back as absent
        // and this method would report a spent budget for a write that never
        // happened.
        let layout = LocalSessionSql::load(self).await?;
        let extra_columns = layout.insert_columns();
        let extra_values = layout.insert_values(1);
        let owner_column = layout.column();
        let owner_exists = layout.existing_user(1);
        let sql = format!("INSERT INTO media_session_producer_recovery (
                       user_id, playback_id, recovery_epoch, failed_incarnation_id,
                       failed_producer_attempt, decision_sequence, failed_plan_digest,
                       alternate_plan_digest, decode_restriction, state,
                       created_at_ms, updated_at_ms{extra_columns})
                   SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, 'reserved', $10, $10{extra_values} WHERE 1 = 1{owner_exists}
                   ON CONFLICT ({owner_column}, playback_id, recovery_epoch) DO NOTHING");
        validate_sql(&sql)?;
        // One conditional insert, then a linearizable read. The affected-row
        // count cannot be the answer here: a Hiqlite proposal that reports
        // zero rows may have lost to a competing identity *or* be this
        // caller's own replay, and there is no rollback available afterwards
        // to undo a wrong guess.
        //
        // Two Raft operations rather than one transaction, and that is safe
        // for a specific reason rather than by luck. The only mutations that
        // can land between them are another identity's reserve — a conditional
        // insert, which cannot alter an existing row — and a settle, which is
        // fenced on `failed_incarnation_id` and so can only be this caller's
        // own. `txn` cannot carry the read, because it returns affected rows
        // rather than result sets.
        self.session_client()
            .execute(
                "reserve_producer_recovery",
                sql,
                params!(
                    crate::store::local_media_principal_id(&request.principal)?,
                    request.playback_id.clone(),
                    request.recovery_epoch.clone(),
                    request.failed_incarnation_id.clone(),
                    failed_producer_attempt,
                    decision_sequence,
                    request.failed_plan_digest.clone(),
                    request.alternate_plan_digest.clone(),
                    restriction,
                    now_ms
                ),
            )
            .await
            .map_err(database_error)?;
        let Some(existing) = recovery_row(
            "reserve_producer_recovery",
            self,
            &request.principal,
            &request.playback_id,
            &request.recovery_epoch,
        )
        .await?
        else {
            return Ok(None);
        };
        // A settled row is a spent budget, not a grant. Returning it because
        // its failure identity happens to match would let an owner that
        // already installed an alternative — or already exhausted the attempt
        // — install a second one, which is the refund this ledger exists to
        // make impossible.
        if existing.state != crate::domain::ProducerRecoveryState::Reserved {
            return Ok(None);
        }
        // The row that is there may also be an earlier reservation for a
        // different failure. Telling this caller yes would hand it somebody
        // else's decision to install. The restriction is part of that identity:
        // the conditional insert does not update an existing row, so a request
        // whose restriction differs from the stored one would be told yes and
        // handed a restriction the store never accepted.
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
        crate::store::validated_epoch_key(user_id, playback_id, recovery_epoch)?;
        if failed_incarnation_id.is_empty() || failed_incarnation_id.len() > 128 {
            return Err(StoreError::Task("failed_incarnation_id".to_owned()));
        }
        // Placeholders must first appear in ascending order: Hiqlite's
        // `validate_parameter_order` refuses a statement whose SET clause
        // introduces $4 before the WHERE clause introduces $1, and it refuses
        // it at execution rather than at review. Numbering follows the text.
        //
        // The incarnation predicate is the fence: without it, anything that
        // knows the three key fields can spend somebody else's live
        // reservation, and the owner's own settle would then read back a
        // terminal state it did not write.
        let layout = LocalSessionSql::load(self).await?;
        let owner_predicate = layout.equals(3);
        let sql = format!(
            "UPDATE media_session_producer_recovery
                      SET state = $1, updated_at_ms = $2
                    WHERE {owner_predicate} AND playback_id = $4 AND recovery_epoch = $5
                      AND failed_incarnation_id = $6
                      AND state = 'reserved'"
        );
        validate_sql(&sql)?;
        self.session_client()
            .execute(
                "settle_producer_recovery",
                sql,
                params!(
                    state.as_str().to_owned(),
                    now_ms,
                    user_id,
                    playback_id.to_owned(),
                    recovery_epoch.to_owned(),
                    failed_incarnation_id.to_owned()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(recovery_row(
            "settle_producer_recovery",
            self,
            principal,
            playback_id,
            recovery_epoch,
        )
        .await?
        .filter(|row| row.state == state && row.failed_incarnation_id == failed_incarnation_id))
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
                "invalid recovery principal or epoch key".into(),
            ));
        }
        recovery_row(
            "producer_recovery_for_epoch",
            self,
            principal,
            playback_id,
            recovery_epoch,
        )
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
        let layout = LocalSessionSql::load(self).await?;
        let owner_predicate = layout.equals(2);
        let sql = format!(
            "UPDATE media_session_producer_recovery
                      SET decode_restriction = $1
                    WHERE {owner_predicate} AND playback_id = $3 AND recovery_epoch = $4"
        );
        validate_sql(&sql)?;
        let changed = self
            .session_client()
            .execute(
                "validation_corrupt_recovery_restriction",
                sql,
                params!(
                    stored.to_owned(),
                    user_id,
                    playback_id.to_owned(),
                    recovery_epoch.to_owned()
                ),
            )
            .await
            .map_err(database_error)?;
        Ok(changed > 0)
    }
}

/// The ledger row as it is stored. Read into this first and validated after,
/// with a fallible mapped result. A malformed ownership projection or a
/// `decode_restriction` that will not parse is a refusal rather than a `None`.
struct RecoveryState {
    principal: crate::playback_principal::PlaybackPrincipal,
    failed_incarnation_id: String,
    failed_producer_attempt: i64,
    decision_sequence: i64,
    failed_plan_digest: String,
    alternate_plan_digest: String,
    decode_restriction: Option<String>,
    state: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

struct RecoveryRow(Result<RecoveryState, StoreError>);

impl From<&mut Row<'_>> for RecoveryRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self((|| {
            Ok(RecoveryState {
                principal: decode_session_principal(row)?,
                failed_incarnation_id: row
                    .try_get("failed_incarnation_id")
                    .map_err(database_error)?,
                failed_producer_attempt: row
                    .try_get("failed_producer_attempt")
                    .map_err(database_error)?,
                decision_sequence: row.try_get("decision_sequence").map_err(database_error)?,
                failed_plan_digest: row.try_get("failed_plan_digest").map_err(database_error)?,
                alternate_plan_digest: row
                    .try_get("alternate_plan_digest")
                    .map_err(database_error)?,
                decode_restriction: row.try_get("decode_restriction").map_err(database_error)?,
                state: row.try_get("state").map_err(database_error)?,
                created_at_ms: row.try_get("created_at_ms").map_err(database_error)?,
                updated_at_ms: row.try_get("updated_at_ms").map_err(database_error)?,
            })
        })())
    }
}

const RECOVERY_COLS: &str = "failed_incarnation_id, failed_producer_attempt, decision_sequence,
    failed_plan_digest, alternate_plan_digest, decode_restriction, state,
    created_at_ms, updated_at_ms";

async fn recovery_row(
    method: &'static str,
    store: &HiqliteAuthStore,
    principal: &crate::playback_principal::PlaybackPrincipal,
    playback_id: &str,
    recovery_epoch: &str,
) -> Result<Option<crate::domain::ProducerRecoveryReservation>, StoreError> {
    let layout = LocalSessionSql::load(store).await?;
    let (owner, binding) = principal_lookup(principal)?;
    let principal_columns = layout.projection();
    let bindings = params!(binding, playback_id.to_owned(), recovery_epoch.to_owned());
    let sql = format!(
        "SELECT {principal_columns}, {RECOVERY_COLS} FROM media_session_producer_recovery
          WHERE {owner} AND playback_id = $2 AND recovery_epoch = $3"
    );
    validate_sql(&sql)?;
    let Some(row) = store
        .session_client()
        .query_consistent_map::<RecoveryRow, _>(method, sql, bindings)
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let row = row.0?;
    if &row.principal != principal {
        return Err(StoreError::Task(
            "recovery owner does not match requested principal".into(),
        ));
    }
    // Converted through the shared reader, so that identical stored bytes
    // produce an identical typed answer on both backends.
    crate::store::recovery_reservation_from_row(
        row.principal,
        playback_id,
        recovery_epoch,
        row.failed_incarnation_id,
        row.failed_producer_attempt,
        row.decision_sequence,
        row.failed_plan_digest,
        row.alternate_plan_digest,
        row.decode_restriction,
        &row.state,
        row.created_at_ms,
        row.updated_at_ms,
    )
    .map(Some)
}

#[cfg(test)]
mod live_layout_dispatch_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sharing_route_decoder_tests;

async fn renew_with_authority(
    store: &HiqliteAuthStore,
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
    if renewals.is_empty() {
        return Ok(Vec::new());
    }
    if authority.is_some() && session_layout(store, true).await? != SessionLayout::Principal {
        return Ok(Vec::new());
    }
    let layout = LocalSessionSql::load(store).await?;
    let owner_column = layout.column();
    let live_local = if authority.is_some() {
        String::new()
    } else {
        layout.live_local_user("media_sessions")
    };
    let live_local_session = if authority.is_some() {
        String::new()
    } else {
        layout.live_local_user("session")
    };
    let owner_fence_key = removed_job_owner_key(owner_node_id);
    let mut statements = Vec::with_capacity(renewals.len().saturating_mul(3));
    #[cfg(feature = "fixtures")]
    let mut validation_refused = None;
    if let Some(authority) = authority {
        if renewals.len() != 1 {
            return Ok(Vec::new());
        }
        let Some(guard) = super::sharing_source_sessions::source_owned_renewal_guard(
            authority,
            &renewals[0],
            now_ms,
            lease_expires_at_ms,
        )?
        else {
            return Ok(Vec::new());
        };
        #[cfg(feature = "fixtures")]
        {
            let pause = SOURCE_RESOURCE_RENEWAL
                .try_with(|()| {
                    SOURCE_RENEWAL_PAUSES
                        .lock()
                        .expect("Source renewal fixtures")
                        .remove(&authority.assignment.binding.incarnation_id())
                })
                .ok()
                .flatten();
            if let Some(pause) = pause {
                // The third bound value is both the guard's heartbeat upper
                // timestamp and its exact route observation time.
                let super::sharing::Value::Integer(observed_at_ms) = &guard.1[2] else {
                    unreachable!("Source renewal clock binding");
                };
                let _ = pause.reached.send(*observed_at_ms);
                let _ = pause.propose.await;
                validation_refused = Some(pause.refused);
            }
        }
        statements.push(source_statement(guard)?);
    }
    for renewal in renewals {
        let lease_resource = format!("session:{}", renewal.incarnation_id);
        statements.push((
            format!(
                "UPDATE job_leases SET expires_at_ms = $1, revision = revision + 1,
                        updated_at_ms = $2
                  WHERE resource = $3 AND owner_node_id = $4 AND fence = $5
                    AND expires_at_ms > $2 AND revision < 9223372036854775807
                    AND NOT EXISTS (SELECT 1 FROM settings WHERE key = $6)
                    AND expires_at_ms = (SELECT lease_expires_at_ms FROM media_sessions
                      WHERE incarnation_id = $7 AND owner_node_id = $4 AND owner_epoch = $5
                        AND state = 'active' AND lease_expires_at_ms > $2
                        {live_local}
                        AND (publication_ready_at_ms != $8 OR EXISTS (
                          SELECT 1 FROM media_playback_pointers pointer
                           WHERE pointer.{owner_column} = media_sessions.{owner_column}
                             AND pointer.playback_id = media_sessions.playback_id
                             AND pointer.current_incarnation_id = media_sessions.incarnation_id))
                        -- A staged successor's deadline is its whole life; see
                        -- the SQLite backend's renewal for why renewing it is
                        -- the one thing that can make that deadline never
                        -- arrive. Keyed on the ledger row, which commit
                        -- deletes.
                        AND NOT EXISTS (SELECT 1 FROM media_session_preparations staged
                          WHERE staged.staged_incarnation_id = media_sessions.incarnation_id)
                        AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting'
                            AND (media_sessions.publication_ready_at_ms = $8
 OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms)))"
            ),
            params!(
                lease_expires_at_ms,
                now_ms,
                lease_resource.as_str(),
                owner_node_id,
                renewal.owner_epoch,
                owner_fence_key.as_str(),
                renewal.incarnation_id.as_str(),
                MEDIA_SESSION_PUBLICATION_BLOCKED
            ),
        ));
        statements.push((
            // SQLite resolves `$N` by first appearance, not by the
            // number, so the frontier columns must be numbered where they
            // are written or every value in this statement shifts.
            format!(
                "UPDATE media_sessions SET lease_expires_at_ms = $1, updated_at_ms = $2,
                        produced_playable_through_ms = MAX(
                          produced_playable_through_ms, $3),
                        fetched_through_ms = MAX(fetched_through_ms, $4),
                        media_sequence = MAX(media_sequence, $5)
                      WHERE incarnation_id = $6 AND owner_node_id = $7 AND owner_epoch = $8
                        AND state = 'active' AND lease_expires_at_ms > $2
                        {live_local}
                        AND (publication_ready_at_ms != $9 OR EXISTS (
                          SELECT 1 FROM media_playback_pointers pointer
                           WHERE pointer.{owner_column} = media_sessions.{owner_column}
                             AND pointer.playback_id = media_sessions.playback_id
                             AND pointer.current_incarnation_id = media_sessions.incarnation_id))
                        AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                          WHERE request.{owner_column} = media_sessions.{owner_column}
                            AND request.incarnation_id = media_sessions.incarnation_id
                            AND request.state = 'starting'
                            AND (media_sessions.publication_ready_at_ms = $9
 OR request.claim_expires_at_ms <= media_sessions.lease_expires_at_ms))
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $10 AND owner_node_id = $7 AND fence = $8
                            AND expires_at_ms = $1)"
            ),
            params!(
                lease_expires_at_ms,
                now_ms,
                renewal.produced_playable_through_ms,
                renewal.fetched_through_ms,
                renewal.media_sequence,
                renewal.incarnation_id.as_str(),
                owner_node_id,
                renewal.owner_epoch,
                MEDIA_SESSION_PUBLICATION_BLOCKED,
                lease_resource.as_str()
            ),
        ));
        statements.push((
            format!(
                "UPDATE cache_consumer_pins
                    SET expires_at_ms = CASE
                          WHEN expires_at_ms < $1 THEN $1 ELSE expires_at_ms END
                  WHERE consumer_kind = 'media_session' AND consumer_id = $2
                    AND consumer_epoch = $3 AND expires_at_ms > $4
                    AND EXISTS (
                        SELECT 1 FROM transcode_cache_locations location
                         WHERE location.storage_id = cache_consumer_pins.storage_id
                           AND location.recipe_hash = cache_consumer_pins.recipe_hash
                           AND location.generation_id = cache_consumer_pins.generation_id
                           AND location.storage_class = 'shared'
                           AND location.complete = 1)
                    AND EXISTS (
                        SELECT 1 FROM media_sessions session
                         WHERE session.incarnation_id = $2
                           AND session.owner_node_id = $5
                           AND session.owner_epoch = $3
                           AND session.state = 'active'
                           {live_local_session}
                           AND session.lease_expires_at_ms = $1
                           AND (session.publication_ready_at_ms != $6 OR EXISTS (
                             SELECT 1 FROM media_playback_pointers pointer
                              WHERE pointer.{owner_column} = session.{owner_column}
                                AND pointer.playback_id = session.playback_id
                                AND pointer.current_incarnation_id = session.incarnation_id))
                           AND NOT EXISTS (SELECT 1 FROM media_session_requests request
                             WHERE request.{owner_column} = session.{owner_column}
                               AND request.incarnation_id = session.incarnation_id
                               AND request.state = 'starting'
                               AND (session.publication_ready_at_ms = $6
 OR request.claim_expires_at_ms <= session.lease_expires_at_ms)))"
            ),
            params!(
                lease_expires_at_ms,
                renewal.incarnation_id.as_str(),
                renewal.owner_epoch,
                now_ms,
                owner_node_id,
                MEDIA_SESSION_PUBLICATION_BLOCKED
            ),
        ));
    }
    let result = store
        .session_client()
        .txn("renew_with_authority", statements)
        .await;
    let mut changed = match result {
        Err(error) => {
            let error = database_error(error);
            if authority.is_some() && super::sharing_source_sessions::source_write_refused(&error) {
                #[cfg(feature = "fixtures")]
                if let Some(refused) = validation_refused {
                    let _ = refused.send(());
                }
                return Ok(Vec::new());
            }
            return Err(error);
        }
        Ok(rows) => match rows
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)
        {
            Ok(rows) => rows,
            Err(error)
                if authority.is_some()
                    && super::sharing_source_sessions::source_write_refused(&error) =>
            {
                #[cfg(feature = "fixtures")]
                if let Some(refused) = validation_refused {
                    let _ = refused.send(());
                }
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        },
    };
    if authority.is_some() {
        changed.remove(0);
    }
    Ok(renewals
        .iter()
        .zip(changed.chunks_exact(3))
        .filter(|(_, rows)| rows[0..2] == [1, 1])
        .map(|(renewal, _)| renewal.incarnation_id.clone())
        .collect())
}

/// One `prepared_output::SEALED` row.
struct SealedRow {
    sealed: i64,
}

impl From<&mut Row<'_>> for SealedRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            sealed: row.get("sealed"),
        }
    }
}
