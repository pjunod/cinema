//! The complete replicated durable-store backend.
//!
//! The trait implementations are split across this module and the sibling
//! catalogue, media, and durable modules. SQLite remains the daemon's selected
//! [`Store`](super::Store) until M2 imports existing state and activates this
//! backend; backend completeness alone is not permission to skip that gate.

mod dispatch_turns;

#[cfg(test)]
use super::AUTH_PROTOCOL_VERSION;
use super::{
    AUTH_PROTOCOL_MAX, AUTH_PROTOCOL_MIN, AUTH_SCHEMA_MIGRATION_SOURCE, AUTH_SCHEMA_VERSION,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::{Client, Params, Row};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::replicated::ReplicatedSql;
use super::telemetry::NodeLocalTelemetry;
use super::{
    bounded_device_label, keys, validate_generated_settings, ApiKeyStore, ArtworkRepairFence,
    CacheAdminMutationClaim, DeleteTokenByPrefixOutcome, MetricsStore, NetworkPriorStore,
    PlaybackDeviceCaps, PlaybackTelemetryStore, PrometheusStoreSnapshot, SettingsStore,
    TokenAuthentication, TokenSummary, UserStore, MAX_DEVICE_LABEL_BYTES, TOKEN_SUMMARY_MAX,
};
use crate::domain::{
    ApiKey, NetworkPrior, NetworkPriorObservation, OfflinePackageStats, PlaybackEvent,
    PlaybackEventQuery, User,
};
use crate::error::StoreError;

type SchemaMigrationTransaction<'a> = std::pin::Pin<
    Box<dyn Future<Output = Result<Vec<Result<usize, hiqlite::Error>>, StoreError>> + Send + 'a>,
>;

/// One schema installer or settlement, erased like the transaction above so
/// its caller keeps a pointer, not the concrete future, in its own poll frame.
type SchemaMigrationStep<'a> =
    std::pin::Pin<Box<dyn Future<Output = Result<(), StoreError>> + Send + 'a>>;

/// Installs one part of the current schema; see
/// [`HiqliteAuthStore::CURRENT_SCHEMA_INSTALLERS`].
type SchemaInstaller =
    for<'a> fn(&'a HiqliteAuthStore, SchemaMigrationAdmission<'a>, bool) -> SchemaMigrationStep<'a>;

/// Synchronous admission immediately before a NEW migration submission.
/// Settlement of an accepted transaction never consults this callback.
type SchemaMigrationAdmission<'a> = Option<&'a (dyn Fn() -> Result<(), StoreError> + Send + Sync)>;

fn admit_schema_migration(admission: SchemaMigrationAdmission<'_>) -> Result<(), StoreError> {
    if let Some(admission) = admission {
        admission()?;
    }
    Ok(())
}

// v6 adds revision-bound ebook reading state; v7 adds first-class book facts;
// v8 adds monotone cluster-work leases; v9 adds the distributed whole-title
// speculative-transcode queue; v10 adds live media-session routing; v11 adds
// storage-keyed shared-cache generations and reader pins; v12 adds the small
// replicated catalog and fenced queue for content-addressed fragment indexes;
// v13 adds durable operator analysis requests ahead of content addressing;
// v14 adds bounded terminal-control acknowledgement replay; v15 adds the
// indexes that keep the analysis operations projection cheap under polling;
// v16 persists the first terminal cause; v17 adds the replacement-publication
// fence; v18 installs the atomic request-claim trigger for that fence on
// clusters which had already reached v17; v19 stores the Dolby Vision record
// columns; v20 adds replicated semantic timeline annotations; v21 adds
// separately fenced manual overrides; v22 admits semantic marker jobs to the
// analysis queue; v23 adds the staged-generation ledger, which is what lets a
// successor session exist without being current; v24 adds the permanent
// Profile 7 conversion ledger; v25 adds its non-cascading, attempt-identified
// permanent recovery guard; v26 retains per-attempt failure history; v27
// records the requested video identity; v28 stores desired playback
// selection; v29 fences pointer writes against that selection; v30 indexes
// terminal analysis identity lookups so retention cannot stall Raft; v31
// adds the predecessor drain deadline and its old-writer ownership fence; v32
// persists the decoder-recovery budget; v33 gives sessions a durable recovery
// epoch; v34 adds an incarnation fence and monotone decoder-recovery state to
// offline package claims; v35-v40 add library channels, DVR, subject matching,
// DVR event history, and the source video sample-entry fact; v41 adds typed
// content-analysis diagnostics, fixed retry deadlines, identity-aware request
// indexes, and durable repair receipts; v43 retains source luminance facts.
// The dispatcher applies every additive v5→v81 step through Raft before the
// daemon opens the store; coordinated Source activation at v82 is separate.
// v5 remains a supported direct-upgrade source so an offline node need not
// install every intermediate Cinema release; older or future schemas still
// fail closed. Version-step targets are named independently of
// `AUTH_SCHEMA_VERSION` so a later bump cannot silently make an older handler
// skip intermediate migrations.
const FRAGMENT_INDEX_SCHEMA_VERSION: i64 = 12;
const ANALYSIS_REQUEST_SCHEMA_VERSION: i64 = 13;
const TERMINAL_ACK_SCHEMA_VERSION: i64 = 14;
const ANALYSIS_HISTORY_INDEX_SCHEMA_VERSION: i64 = 15;
const TERMINAL_REASON_SCHEMA_VERSION: i64 = 16;
const PUBLICATION_FENCE_SCHEMA_VERSION: i64 = 17;
const PUBLICATION_CLAIM_SCHEMA_VERSION: i64 = 18;
const DOLBY_VISION_COLUMNS_SCHEMA_VERSION: i64 = 19;
const TIMELINE_ANNOTATIONS_SCHEMA_VERSION: i64 = 20;
const TIMELINE_MANUAL_OVERRIDES_SCHEMA_VERSION: i64 = 21;
const ANALYSIS_COMPONENT_SCHEMA_VERSION: i64 = 22;
const STAGED_GENERATION_SCHEMA_VERSION: i64 = 23;
const DV_CONVERSIONS_SCHEMA_VERSION: i64 = 24;
const DV_RECOVERY_GUARDS_SCHEMA_VERSION: i64 = 25;
const ATTEMPT_ERRORS_SCHEMA_VERSION: i64 = 26;
const REQUEST_IDENTITY_SCHEMA_VERSION: i64 = 27;
const DESIRED_SELECTION_SCHEMA_VERSION: i64 = 28;
const POINTER_DESIRED_FENCE_SCHEMA_VERSION: i64 = 29;
const ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_VERSION: i64 = 30;
const DRAIN_DEADLINE_SCHEMA_VERSION: i64 = 31;
const PRODUCER_RECOVERY_SCHEMA_VERSION: i64 = 32;
const RECOVERY_EPOCH_SCHEMA_VERSION: i64 = 33;
const OFFLINE_RECOVERY_CLAIM_SCHEMA_VERSION: i64 = 34;
const LIBRARY_CHANNELS_SCHEMA_VERSION: i64 = 35;
const LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_VERSION: i64 = 36;
const DVR_SCHEMA_VERSION: i64 = 37;
const SUBJECT_SCHEMA_VERSION: i64 = 38;
const DVR_EVENT_SCHEMA_VERSION: i64 = 39;
const VIDEO_CODEC_TAG_SCHEMA_VERSION: i64 = 40;
const CLASSIFICATION_SCHEMA_VERSION: i64 = 41;
const CONTENT_ANALYSIS_REPAIR_SCHEMA_VERSION: i64 = 42;
const FIELD_ORDER_SCHEMA_VERSION: i64 = 43;
// S-07 drafted the luminance columns as v43; S-08's field-order column reached
// main first, so the luminance step appends after it.
const LUMINANCE_SCHEMA_VERSION: i64 = 44;
const DOWNLOADED_SUBTITLES_SCHEMA_VERSION: i64 = 45;
const DOWNLOADED_SUBTITLES_SCHEMA_MIGRATION_SOURCE: i64 = LUMINANCE_SCHEMA_VERSION;
const FILE_GRANTS_SCHEMA_VERSION: i64 = 46;
const FILE_GRANTS_SCHEMA_MIGRATION_SOURCE: i64 = DOWNLOADED_SUBTITLES_SCHEMA_VERSION;
const SUBTITLE_SOURCE_SCHEMA_VERSION: i64 = 47;
const SUBTITLE_SOURCE_SCHEMA_MIGRATION_SOURCE: i64 = FILE_GRANTS_SCHEMA_VERSION;
/// K-05 M5: the catalogue read indexes (`sql_source::ITEM_READ_INDEXES`).
const ITEM_READ_INDEXES_SCHEMA_VERSION: i64 = 48;
const ITEM_READ_INDEXES_SCHEMA_MIGRATION_SOURCE: i64 = SUBTITLE_SOURCE_SCHEMA_VERSION;
const BACKGROUND_JOBS_SCHEMA_VERSION: i64 = 49;
const BACKGROUND_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = ITEM_READ_INDEXES_SCHEMA_VERSION;
const LIBRARY_JOBS_SCHEMA_VERSION: i64 = 50;
const LIBRARY_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = BACKGROUND_JOBS_SCHEMA_VERSION;
const LIBRARY_REQUESTS_SCHEMA_VERSION: i64 = 51;
const LIBRARY_REQUESTS_SCHEMA_MIGRATION_SOURCE: i64 = LIBRARY_JOBS_SCHEMA_VERSION;
const JOB_RESOURCES_SCHEMA_VERSION: i64 = 52;
const JOB_RESOURCES_SCHEMA_MIGRATION_SOURCE: i64 = LIBRARY_REQUESTS_SCHEMA_VERSION;
const PROVIDER_BUDGET_SCHEMA_VERSION: i64 = 53;
const PROVIDER_BUDGET_SCHEMA_MIGRATION_SOURCE: i64 = JOB_RESOURCES_SCHEMA_VERSION;
const SUBTITLE_JOBS_SCHEMA_VERSION: i64 = 54;
const SUBTITLE_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = PROVIDER_BUDGET_SCHEMA_VERSION;
const ARTWORK_JOBS_SCHEMA_VERSION: i64 = 55;
const ARTWORK_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = SUBTITLE_JOBS_SCHEMA_VERSION;
const TRANSCODE_COPIES_SCHEMA_VERSION: i64 = 56;
const TRANSCODE_COPIES_SCHEMA_MIGRATION_SOURCE: i64 = ARTWORK_JOBS_SCHEMA_VERSION;
const PREDICTIONS_SCHEMA_VERSION: i64 = 57;
const PREDICTIONS_SCHEMA_MIGRATION_SOURCE: i64 = TRANSCODE_COPIES_SCHEMA_VERSION;
const EMBEDDINGS_SCHEMA_VERSION: i64 = 58;
const EMBEDDINGS_SCHEMA_MIGRATION_SOURCE: i64 = PREDICTIONS_SCHEMA_VERSION;
const PROBE_JOBS_SCHEMA_VERSION: i64 = 59;
const PROBE_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = EMBEDDINGS_SCHEMA_VERSION;
const INTEGRITY_JOBS_SCHEMA_VERSION: i64 = 60;
const INTEGRITY_JOBS_SCHEMA_MIGRATION_SOURCE: i64 = PROBE_JOBS_SCHEMA_VERSION;
const LIVE_TV_RESOURCE_SCHEMA_VERSION: i64 = 61;
const LIVE_TV_RESOURCE_SCHEMA_MIGRATION_SOURCE: i64 = INTEGRITY_JOBS_SCHEMA_VERSION;
const SUBTITLE_RECONCILE_SCHEMA_VERSION: i64 = 62;
const SUBTITLE_RECONCILE_SCHEMA_MIGRATION_SOURCE: i64 = LIVE_TV_RESOURCE_SCHEMA_VERSION;
const JOB_RETENTION_SCHEMA_VERSION: i64 = 63;
const JOB_RETENTION_SCHEMA_MIGRATION_SOURCE: i64 = SUBTITLE_RECONCILE_SCHEMA_VERSION;
const RECEIPT_PRESSURE_SCHEMA_VERSION: i64 = 64;
const RECEIPT_PRESSURE_SCHEMA_MIGRATION_SOURCE: i64 = JOB_RETENTION_SCHEMA_VERSION;
const VIEWER_ANALYSIS_SCHEMA_VERSION: i64 = 65;
const VIEWER_ANALYSIS_SCHEMA_MIGRATION_SOURCE: i64 = RECEIPT_PRESSURE_SCHEMA_VERSION;
const ANALYSIS_RESULT_LOOKUP_SCHEMA_VERSION: i64 = 66;
const ANALYSIS_RESULT_LOOKUP_SCHEMA_MIGRATION_SOURCE: i64 = VIEWER_ANALYSIS_SCHEMA_VERSION;
const PREPARATION_INDEX_SCHEMA_VERSION: i64 = 67;
const PREPARATION_INDEX_SCHEMA_MIGRATION_SOURCE: i64 = ANALYSIS_RESULT_LOOKUP_SCHEMA_VERSION;
const DV_REQUEST_PROVENANCE_SCHEMA_VERSION: i64 = 68;
const DV_REQUEST_PROVENANCE_SCHEMA_MIGRATION_SOURCE: i64 = PREPARATION_INDEX_SCHEMA_VERSION;
const PLAYBACK_INPUT_SCHEMA_VERSION: i64 = 69;
const PLAYBACK_INPUT_SCHEMA_MIGRATION_SOURCE: i64 = DV_REQUEST_PROVENANCE_SCHEMA_VERSION;
const OFFLINE_AUDIO_SCHEMA_VERSION: i64 = 70;
const OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE: i64 = PLAYBACK_INPUT_SCHEMA_VERSION;
const COPY_OUTPUT_SCHEMA_VERSION: i64 = 71;
const COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE: i64 = OFFLINE_AUDIO_SCHEMA_VERSION;
const CANDIDATE_RECOVERY_SCHEMA_VERSION: i64 = 72;
const CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE: i64 = COPY_OUTPUT_SCHEMA_VERSION;
const ENCODED_OUTPUT_SCHEMA_VERSION: i64 = 73;
const ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE: i64 = CANDIDATE_RECOVERY_SCHEMA_VERSION;
const JELLYFIN_IDENTITY_SCHEMA_VERSION: i64 = 74;
const JELLYFIN_IDENTITY_SCHEMA_MIGRATION_SOURCE: i64 = ENCODED_OUTPUT_SCHEMA_VERSION;
const JELLYFIN_LOGIN_SCHEMA_VERSION: i64 = 75;
const JELLYFIN_LOGIN_SCHEMA_MIGRATION_SOURCE: i64 = JELLYFIN_IDENTITY_SCHEMA_VERSION;
const JELLYFIN_PLAY_SCHEMA_VERSION: i64 = 76;
const JELLYFIN_PLAY_SCHEMA_MIGRATION_SOURCE: i64 = JELLYFIN_LOGIN_SCHEMA_VERSION;
const JELLYFIN_WATCH_SCHEMA_VERSION: i64 = 77;
const JELLYFIN_WATCH_SCHEMA_MIGRATION_SOURCE: i64 = JELLYFIN_PLAY_SCHEMA_VERSION;
const QUALITY_CANCELLATION_SCHEMA_VERSION: i64 = 78;
const QUALITY_CANCELLATION_SCHEMA_MIGRATION_SOURCE: i64 = JELLYFIN_WATCH_SCHEMA_VERSION;
const QUALITY_LEDGER_SCHEMA_VERSION: i64 = 79;
const QUALITY_LEDGER_SCHEMA_MIGRATION_SOURCE: i64 = QUALITY_CANCELLATION_SCHEMA_VERSION;
const SHARING_SCHEMA_VERSION: i64 = 80;
const SHARING_SCHEMA_MIGRATION_SOURCE: i64 = QUALITY_LEDGER_SCHEMA_VERSION;
const SHARING_INGRESS_SCHEMA_VERSION: i64 = 81;
// Frozen private Source layout71 is not a composed migration ordinal. Its
// installation identity remains71; current main's ordinal71 means copy output.

pub const AUTH_SCHEMA_BASELINE_VERSION: i64 = SHARING_INGRESS_SCHEMA_VERSION;
// `store_contract.rs` rewinds a real cluster to marker 65 and replays the
// offline-audio step from there; these are the composed ordinals it depends on.
// A renumbering that moves either fails here, not in a contract lane no pull
// request runs.
const _: () = assert!(
    ANALYSIS_RESULT_LOOKUP_SCHEMA_VERSION == 66 && OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE == 69
);
/// The marker the private-lineage bridge stamps: the end of the canonical
/// union it builds (`schema_lineage::bridge_plan`'s `canonical_end`), not the
/// binary's current schema. Steps after it are ordinary dispatcher steps.
const BRIDGED_LINEAGE_SCHEMA_VERSION: i64 = ENCODED_OUTPUT_SCHEMA_VERSION;
/// Leading compare-and-swap for a replicated schema step, bound to the step's
/// source version. Two voters can read the same marker and both submit the
/// step; the trailing marker `UPDATE ... WHERE schema_version = $src` only
/// stops the stale one from moving the marker, not from running its DDL first.
/// A step that drops and recreates objects (the source-guard triggers) would
/// then reinstall a superseded definition under a newer marker. Executed as
/// the transaction's first statement, this guard aborts the stale step before
/// any DDL (`json()` of a non-JSON literal raises), the same mechanism the
/// lineage bridge's CAS uses; `settle_migration_attempt` then sees the marker
/// already past the source and treats the step as completed elsewhere.
const SCHEMA_STEP_SOURCE_GUARD: &str = "SELECT CASE WHEN (SELECT COUNT(*) FROM cluster_meta WHERE singleton=1 AND schema_version=$1)=1 THEN 1 ELSE json('schema migration source is stale') END";
const READING_SCHEMA_VERSION: i64 = 6;
const BOOK_SCHEMA_MIGRATION_SOURCE: i64 = READING_SCHEMA_VERSION;
const LEASE_SCHEMA_MIGRATION_SOURCE: i64 = 7;
const PRETRANSCODE_SCHEMA_MIGRATION_SOURCE: i64 = 8;
const MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE: i64 = 9;
const SHARED_CACHE_SCHEMA_MIGRATION_SOURCE: i64 = 10;
const FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE: i64 = 11;
const ANALYSIS_REQUEST_SCHEMA_MIGRATION_SOURCE: i64 = FRAGMENT_INDEX_SCHEMA_VERSION;
const TERMINAL_ACK_SCHEMA_MIGRATION_SOURCE: i64 = ANALYSIS_REQUEST_SCHEMA_VERSION;
const ANALYSIS_HISTORY_INDEX_SCHEMA_MIGRATION_SOURCE: i64 = TERMINAL_ACK_SCHEMA_VERSION;
const TERMINAL_REASON_SCHEMA_MIGRATION_SOURCE: i64 = ANALYSIS_HISTORY_INDEX_SCHEMA_VERSION;
const PUBLICATION_FENCE_SCHEMA_MIGRATION_SOURCE: i64 = TERMINAL_REASON_SCHEMA_VERSION;
const PUBLICATION_CLAIM_SCHEMA_MIGRATION_SOURCE: i64 = PUBLICATION_FENCE_SCHEMA_VERSION;
const DOLBY_VISION_COLUMNS_SCHEMA_MIGRATION_SOURCE: i64 = PUBLICATION_CLAIM_SCHEMA_VERSION;
const TIMELINE_ANNOTATIONS_SCHEMA_MIGRATION_SOURCE: i64 = DOLBY_VISION_COLUMNS_SCHEMA_VERSION;
const TIMELINE_MANUAL_OVERRIDES_SCHEMA_MIGRATION_SOURCE: i64 = TIMELINE_ANNOTATIONS_SCHEMA_VERSION;
const ANALYSIS_COMPONENT_SCHEMA_MIGRATION_SOURCE: i64 = TIMELINE_MANUAL_OVERRIDES_SCHEMA_VERSION;
const STAGED_GENERATION_SCHEMA_MIGRATION_SOURCE: i64 = ANALYSIS_COMPONENT_SCHEMA_VERSION;
const DV_CONVERSIONS_SCHEMA_MIGRATION_SOURCE: i64 = STAGED_GENERATION_SCHEMA_VERSION;
const DV_RECOVERY_GUARDS_SCHEMA_MIGRATION_SOURCE: i64 = DV_CONVERSIONS_SCHEMA_VERSION;
const ATTEMPT_ERRORS_SCHEMA_MIGRATION_SOURCE: i64 = DV_RECOVERY_GUARDS_SCHEMA_VERSION;
const REQUEST_IDENTITY_SCHEMA_MIGRATION_SOURCE: i64 = ATTEMPT_ERRORS_SCHEMA_VERSION;
const DESIRED_SELECTION_SCHEMA_MIGRATION_SOURCE: i64 = REQUEST_IDENTITY_SCHEMA_VERSION;
const POINTER_DESIRED_FENCE_SCHEMA_MIGRATION_SOURCE: i64 = DESIRED_SELECTION_SCHEMA_VERSION;
// The decoder-recovery pair moved behind the desired-selection pair in the
// first merge, then behind main's terminal-identity index in this freeze. The
// chain is positional, so a source is whichever version now precedes the step.
const ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_MIGRATION_SOURCE: i64 =
    POINTER_DESIRED_FENCE_SCHEMA_VERSION;
const DRAIN_DEADLINE_SCHEMA_MIGRATION_SOURCE: i64 = ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_VERSION;
const PRODUCER_RECOVERY_SCHEMA_MIGRATION_SOURCE: i64 = DRAIN_DEADLINE_SCHEMA_VERSION;
const RECOVERY_EPOCH_SCHEMA_MIGRATION_SOURCE: i64 = PRODUCER_RECOVERY_SCHEMA_VERSION;
const OFFLINE_RECOVERY_CLAIM_SCHEMA_MIGRATION_SOURCE: i64 = RECOVERY_EPOCH_SCHEMA_VERSION;
const LIBRARY_CHANNELS_SCHEMA_MIGRATION_SOURCE: i64 = OFFLINE_RECOVERY_CLAIM_SCHEMA_VERSION;
const LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_MIGRATION_SOURCE: i64 = LIBRARY_CHANNELS_SCHEMA_VERSION;
const DVR_SCHEMA_MIGRATION_SOURCE: i64 = LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_VERSION;
const DVR_EVENT_SCHEMA_MIGRATION_SOURCE: i64 = SUBJECT_SCHEMA_VERSION;
const VIDEO_CODEC_TAG_SCHEMA_MIGRATION_SOURCE: i64 = DVR_EVENT_SCHEMA_VERSION;
const CONTENT_ANALYSIS_REPAIR_SCHEMA_MIGRATION_SOURCE: i64 = CLASSIFICATION_SCHEMA_VERSION;
const FIELD_ORDER_SCHEMA_MIGRATION_SOURCE: i64 = CONTENT_ANALYSIS_REPAIR_SCHEMA_VERSION;
const LUMINANCE_SCHEMA_MIGRATION_SOURCE: i64 = FIELD_ORDER_SCHEMA_VERSION;
/// The protocol under which a cluster can admit a non-voting learner at all.
///
/// Named separately from [`AUTH_PROTOCOL_MAX`] because the two mean different
/// things: `AUTH_PROTOCOL_MAX` is "the newest thing this build implements" and
/// moves with every future protocol, while this is "the protocol that carries
/// learner admission" and must not.
pub const AUTH_LEARNER_PROTOCOL: i64 = 5;

/// How often [`TimedClient::catch_up_local_replica`] looks at the applied index.
const LOCAL_CATCH_UP_POLL: Duration = Duration::from_millis(5);
/// Its limit: short enough to leave the request that wrote room to answer.
const LOCAL_CATCH_UP_LIMIT: Duration = Duration::from_secs(2);
const STORE_TIMEOUT: Duration = crate::cluster::timing::store::STORE_TIMEOUT;
const AUTHORITY_READ_TIMEOUT_RETRY_DELAY: Duration =
    crate::cluster::timing::store::AUTHORITY_READ_TIMEOUT_RETRY_DELAY;
const AUTHORITY_READ_TIMEOUT_MAX_ATTEMPTS: usize =
    crate::cluster::timing::store::AUTHORITY_READ_TIMEOUT_MAX_ATTEMPTS;
const AUTHORITY_QUORUM_RETRY_INITIAL_DELAY: Duration =
    crate::cluster::timing::store::AUTHORITY_QUORUM_RETRY_INITIAL_DELAY;
const AUTHORITY_QUORUM_RETRY_MAX_BACKOFF: Duration =
    crate::cluster::timing::store::AUTHORITY_QUORUM_RETRY_MAX_BACKOFF;
const AUTHORITY_QUORUM_RETRY_JITTER_RANGE_MILLIS: u8 =
    crate::cluster::timing::store::AUTHORITY_QUORUM_RETRY_JITTER_RANGE_MILLIS;
const AUTHORITY_QUORUM_RETRY_MAX_DELAY: Duration =
    crate::cluster::timing::store::AUTHORITY_QUORUM_RETRY_MAX_DELAY;
const AUTHORITY_QUORUM_RECOVERY_BUDGET: Duration =
    crate::cluster::timing::store::AUTHORITY_QUORUM_RECOVERY_BUDGET;
const IDEMPOTENT_WRITE_RETRY_DELAY: Duration =
    crate::cluster::timing::store::IDEMPOTENT_WRITE_RETRY_DELAY;
const IDEMPOTENT_WRITE_MAX_ATTEMPTS: usize =
    crate::cluster::timing::store::IDEMPOTENT_WRITE_MAX_ATTEMPTS;
pub(super) const REPLICATED_STORE_TIMEOUT: &str = "replicated store operation timed out";

impl StoreError {
    /// A replicated call answered [`REPLICATED_STORE_TIMEOUT`]: its bounded
    /// per-attempt wait for consensus expired, and a write may still have
    /// committed behind the answer. Callers holding an exact-identity,
    /// replay-safe write resolve it by replaying under current authority;
    /// nothing else is commit-unknown (refusals and real database faults stay
    /// what they are).
    pub fn is_commit_unknown(&self) -> bool {
        matches!(self, Self::Database(message) if message == REPLICATED_STORE_TIMEOUT)
    }
}
const AUTH_TOKEN_POLICY_WRITE_SQL: &str = "INSERT INTO settings (key, value, updated_at) \
     SELECT $1, $2, $3 WHERE EXISTS (\
       SELECT 1 FROM cluster_cache_admin_revocation_leases WHERE claim_id = $4) \
     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at";

const CREDENTIAL_MUTATION_INTENT_BEGIN_SQL: &str =
    "INSERT INTO cluster_credential_mutation_intents (singleton) VALUES (1)";
const CREDENTIAL_MUTATION_INTENT_END_SQL: &str =
    "DELETE FROM cluster_credential_mutation_intents WHERE singleton = 1";

pub(super) const AUTH_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS cluster_meta (
    singleton        INTEGER PRIMARY KEY CHECK (singleton = 1),
    schema_version   INTEGER NOT NULL,
    protocol_min     INTEGER NOT NULL,
    protocol_max     INTEGER NOT NULL,
    migrated_at      INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    is_admin      INTEGER NOT NULL,
    created_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS tokens (
    token_hash   TEXT PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    device       TEXT,
    created_at   INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
) STRICT;

-- Present in the authentication schema as well as the membership schema so
-- current Store transactions can carry their proof before the first cluster
-- heartbeat. The row exists only inside one replicated transaction.
CREATE TABLE IF NOT EXISTS cluster_credential_mutation_intents (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1)
) STRICT;

-- Permanent only after the exact committed roster concurrently proves the
-- credential-revocation protocol. Membership owns publication of this row.
CREATE TABLE IF NOT EXISTS cluster_credential_guard_activation (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1)
) STRICT;

CREATE TABLE IF NOT EXISTS api_keys (
    id           INTEGER PRIMARY KEY,
    name         TEXT NOT NULL,
    key_hash     TEXT NOT NULL UNIQUE,
    scopes       TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    disabled     INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS job_leases (
    resource       TEXT PRIMARY KEY,
    owner_node_id  TEXT NOT NULL,
    fence          INTEGER NOT NULL CHECK (fence > 0),
    revision       INTEGER NOT NULL CHECK (revision > 0),
    expires_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL
) STRICT;
"#;

/// What one binary can participate in: its supported schema maximum and every
/// protocol in an inclusive range. Current v71 also reads the unchanged v70
/// baseline; the nonrolling Source factory owns that optional transition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterCompatibility {
    pub schema_version: i64,
    pub protocol_min: i64,
    pub protocol_max: i64,
}

/// Deterministic client-call accounting for clustered-read regression gates.
///
/// These are attempted [`TimedClient`] API calls, not network RTTs, quorum
/// messages, or a claim that a non-consistent query executed locally. The
/// validation feature is absent from production builds.
#[cfg(feature = "cluster-read-cost-validation")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiqliteOperationCounts {
    pub consistent_query_calls: u64,
    pub non_consistent_query_calls: u64,
    pub write_calls: u64,
}

#[cfg(feature = "cluster-read-cost-validation")]
#[derive(Default)]
struct OperationCounters {
    consistent_query_calls: AtomicU64,
    non_consistent_query_calls: AtomicU64,
    write_calls: AtomicU64,
    fail_next_non_consistent_query: AtomicBool,
    fail_next_idempotent_write_after_commit: AtomicBool,
}

#[cfg(feature = "cluster-read-cost-validation")]
impl OperationCounters {
    fn reset(&self) {
        self.consistent_query_calls.store(0, Ordering::Relaxed);
        self.non_consistent_query_calls.store(0, Ordering::Relaxed);
        self.write_calls.store(0, Ordering::Relaxed);
        self.fail_next_non_consistent_query
            .store(false, Ordering::Relaxed);
        self.fail_next_idempotent_write_after_commit
            .store(false, Ordering::Relaxed);
    }

    fn snapshot(&self) -> HiqliteOperationCounts {
        HiqliteOperationCounts {
            consistent_query_calls: self.consistent_query_calls.load(Ordering::Relaxed),
            non_consistent_query_calls: self.non_consistent_query_calls.load(Ordering::Relaxed),
            write_calls: self.write_calls.load(Ordering::Relaxed),
        }
    }
}

impl ClusterCompatibility {
    pub const CURRENT: Self = Self {
        schema_version: AUTH_SCHEMA_VERSION,
        protocol_min: AUTH_PROTOCOL_MIN,
        protocol_max: AUTH_PROTOCOL_MAX,
    };

    /// The P6 compatibility rule, in one place.
    ///
    /// `cluster_min..=cluster_max` is the range of protocols the cluster's
    /// features are *actively using*, so a participant has to implement all of
    /// it — not merely overlap with it. Overlap would let a binary that only
    /// speaks 4 join a cluster whose learners depend on 5.
    #[must_use]
    pub fn covers(&self, cluster_min: i64, cluster_max: i64) -> bool {
        self.protocol_min <= cluster_min && cluster_max <= self.protocol_max
    }

    /// Why this binary cannot participate, written for an operator reading a
    /// log at three in the morning: which side is behind, and what to do.
    #[must_use]
    pub fn protocol_refusal(&self, cluster_min: i64, cluster_max: i64) -> String {
        if cluster_max > self.protocol_max {
            format!(
                "this cluster has activated protocol {cluster_max} (active range \
                 {cluster_min}..={cluster_max}) and this binary is too old for it: it implements \
                 only protocol {}..={}. Install a build that supports protocol {cluster_max} on \
                 this node, or deactivate protocol {cluster_max} from a node that already runs \
                 the newer build.",
                self.protocol_min, self.protocol_max
            )
        } else {
            format!(
                "this cluster still requires protocol {cluster_min} (active range \
                 {cluster_min}..={cluster_max}) and this binary is too new for it: it implements \
                 only protocol {}..={} and has dropped protocol {cluster_min}. Move the cluster \
                 forward from a node that still supports protocol {cluster_min}, or install a \
                 build that still supports it on this node.",
                self.protocol_min, self.protocol_max
            )
        }
    }
}

/// A hiqlite client implementing the complete replicated [`Store`](super::Store).
#[derive(Clone)]
pub struct HiqliteAuthStore {
    client: TimedClient,
    clock: Arc<dyn Clock>,
    telemetry: NodeLocalTelemetry,
    activity_refreshes: Arc<ActivityRefreshGate>,
    cache_touches: Arc<ReplaceableWriteGate<CacheTouchKey>>,
    watch_fences: Arc<super::watch_fence::WatchWriteFences>,
    pub(super) media_session_projection: Arc<std::sync::atomic::AtomicU8>,
    enhancement_admin_priority_schema: Arc<AtomicBool>,
    source_service_dispatch: Arc<tokio::sync::OnceCell<bool>>,
    /// Set once this process has seen the committed adaptive attempt tables
    /// (`media_resource_requests`). They are installed by an append-only
    /// migration and never dropped, so a seen table stays installed and
    /// session maintenance stops re-reading the catalogue for it.
    pub(super) adaptive_attempt_tables_seen: Arc<AtomicBool>,
    /// Conformance observation slot for the chosen fenced insertion; shared
    /// by clones of this handle, private to it. Contract-test builds only.
    #[cfg(feature = "hiqlite-contract-tests")]
    pub(super) insertion_seam: super::hiqlite_publication::conformance::InsertionSeamSlot,
}

/// Cache activity is advisory recency, not ownership or completion. One
/// successful quorum write therefore covers repeated touches of the same
/// location for this bounded interval. Completion, invalidation, and removal
/// never enter this gate and remain synchronous durable mutations.
pub(super) const CACHE_TOUCH_COMMIT_WINDOW: Duration = Duration::from_secs(5);
const REPLACEABLE_WRITE_GATE_MAX_KEYS: usize = 4_096;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum CacheTouchKey {
    Claim {
        recipe_hash: String,
        node_id: String,
    },
    Use {
        recipe_hash: String,
        node_id: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReplaceableWriteOutcome {
    Submitted,
    Suppressed,
}

struct ReplaceableWriteGate<K> {
    keys: Mutex<HashMap<K, Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>>>>,
}

impl<K> Default for ReplaceableWriteGate<K> {
    fn default() -> Self {
        Self {
            keys: Mutex::new(HashMap::new()),
        }
    }
}

impl<K> ReplaceableWriteGate<K>
where
    K: Clone + Eq + Hash,
{
    fn key_state(
        &self,
        key: K,
        window: Duration,
    ) -> Arc<tokio::sync::Mutex<Option<tokio::time::Instant>>> {
        let now = tokio::time::Instant::now();
        let mut keys = self
            .keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(state) = keys.get(&key) {
            // A hot existing identity stays O(1), including at the cap. Full
            // scans are paid only by a caller attempting to admit a new key.
            return Arc::clone(state);
        }
        if keys.len() >= REPLACEABLE_WRITE_GATE_MAX_KEYS {
            keys.retain(|_, state| {
                if Arc::strong_count(state) > 1 {
                    return true;
                }
                state.try_lock().map_or(true, |last| {
                    last.is_some_and(|committed| now.duration_since(committed) < window)
                })
            });
        }
        if keys.len() >= REPLACEABLE_WRITE_GATE_MAX_KEYS {
            // Cardinality pressure may reduce coalescing efficiency, but must
            // never turn untrusted recipe identities into unbounded process
            // memory or suppress one identity using another identity's state.
            return Arc::new(tokio::sync::Mutex::new(None));
        }
        Arc::clone(
            keys.entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(None))),
        )
    }

    /// Serialize only equal identities. A waiter observes the first write's
    /// result before it may report suppression; failures leave no reservation
    /// and the next waiter retries instead of receiving an optimistic success.
    async fn run<F>(
        &self,
        key: K,
        window: Duration,
        operation: F,
    ) -> Result<ReplaceableWriteOutcome, StoreError>
    where
        F: Future<Output = Result<(), StoreError>>,
    {
        let state = self.key_state(key, window);
        let mut last_committed = state.lock().await;
        if last_committed
            .is_some_and(|committed| tokio::time::Instant::now().duration_since(committed) < window)
        {
            return Ok(ReplaceableWriteOutcome::Suppressed);
        }
        // Anchor the durability window before dispatch. A slow quorum write
        // must consume its own latency budget instead of extending a nominal
        // five-second cache window to five seconds after acknowledgement.
        let admitted_at = tokio::time::Instant::now();
        operation.await?;
        *last_committed = Some(admitted_at);
        Ok(ReplaceableWriteOutcome::Submitted)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum ActivityCredential {
    Token(String),
    ApiKey(i64),
}

#[derive(Default)]
struct ActivityRefreshGate {
    reservations: Mutex<HashMap<ActivityCredential, i64>>,
}

impl ActivityRefreshGate {
    fn try_reserve(
        self: &Arc<Self>,
        credential: ActivityCredential,
        now: i64,
    ) -> Option<ActivityRefreshReservation> {
        let mut reservations = self
            .reservations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reservations
            .retain(|_, reserved_at| !crate::auth::activity_refresh_due(Some(*reserved_at), now));
        if reservations.contains_key(&credential) {
            return None;
        }
        reservations.insert(credential.clone(), now);
        Some(ActivityRefreshReservation {
            gate: Arc::clone(self),
            credential,
            reserved_at: now,
            retained: false,
        })
    }

    fn release(&self, credential: &ActivityCredential, reserved_at: i64) {
        let mut reservations = self
            .reservations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if reservations.get(credential) == Some(&reserved_at) {
            reservations.remove(credential);
        }
    }

    async fn run<F>(
        self: &Arc<Self>,
        credential: ActivityCredential,
        now: i64,
        operation: F,
    ) -> Result<(), StoreError>
    where
        F: Future<Output = Result<(), StoreError>>,
    {
        let Some(reservation) = self.try_reserve(credential, now) else {
            return Ok(());
        };
        let outcome = operation.await;
        if outcome.is_ok() {
            reservation.retain();
        }
        outcome
    }
}

struct ActivityRefreshReservation {
    gate: Arc<ActivityRefreshGate>,
    credential: ActivityCredential,
    reserved_at: i64,
    retained: bool,
}

impl ActivityRefreshReservation {
    fn retain(mut self) {
        self.retained = true;
    }
}

impl Drop for ActivityRefreshReservation {
    fn drop(&mut self) {
        if !self.retained {
            self.gate.release(&self.credential, self.reserved_at);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum StoreOperationClass {
    LocalRead,
    AuthorityRead,
    Write,
}

impl StoreOperationClass {
    const ALL: [Self; 3] = [Self::LocalRead, Self::AuthorityRead, Self::Write];

    fn index(self) -> usize {
        match self {
            Self::LocalRead => 0,
            Self::AuthorityRead => 1,
            Self::Write => 2,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::LocalRead => "local_read",
            Self::AuthorityRead => "authority_read",
            Self::Write => "write",
        }
    }
}

#[derive(Clone, Copy)]
enum StoreOperationOutcome {
    Ok,
    Error,
    Cancelled,
}

impl StoreOperationOutcome {
    const ALL: [Self; 3] = [Self::Ok, Self::Error, Self::Cancelled];

    fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Error => 1,
            Self::Cancelled => 2,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }
}

const STORE_OPERATION_BUCKETS: [(u64, &str); 12] = [
    (1_000_000, "0.001"),
    (5_000_000, "0.005"),
    (10_000_000, "0.01"),
    (25_000_000, "0.025"),
    (50_000_000, "0.05"),
    (100_000_000, "0.1"),
    (250_000_000, "0.25"),
    (500_000_000, "0.5"),
    (1_000_000_000, "1"),
    (2_500_000_000, "2.5"),
    (5_000_000_000, "5"),
    (10_000_000_000, "10"),
];

#[derive(Default)]
struct StoreOperationCell {
    count: AtomicU64,
    elapsed_nanos: AtomicU64,
    buckets: [AtomicU64; STORE_OPERATION_BUCKETS.len()],
}

/// The most keys each process-wide attribution table (background,
/// membership) holds, its overflow label included. Labels are `&'static str`
/// literals, so the set is bounded by the source (about 530 Store labels and
/// about 100 membership labels today); the cap is the guarantee. Past it an
/// operation is counted under [`super::METHOD_OVERFLOW_LABEL`], never
/// dropped, so a table still sums to the operations it was given.
const MAX_ATTRIBUTED_METHODS: usize = 1024;

struct StoreOperationMetrics {
    cells: [StoreOperationCell; 9],
    /// Operations recorded outside any HTTP request scope, by the method
    /// label that issued them, plus those of a scope made outside any request
    /// once its last holder is dropped. With the request-scoped split, once
    /// every scope has been dropped, each counted operation is in exactly one
    /// of the two.
    background: Mutex<super::MethodOperationCounts>,
    /// Operations the cluster membership manager issued through its
    /// [`super::CountedClient`], by the function that issued them, whatever
    /// the scope. A view across the other two, not a third share.
    membership: Mutex<super::MethodOperationCounts>,
}

impl Default for StoreOperationMetrics {
    fn default() -> Self {
        Self {
            cells: std::array::from_fn(|_| StoreOperationCell::default()),
            background: Mutex::new(super::MethodOperationCounts::default()),
            membership: Mutex::new(super::MethodOperationCounts::default()),
        }
    }
}

impl StoreOperationMetrics {
    fn saturating_add(target: &AtomicU64, amount: u64) {
        let _ = target.try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            (current != u64::MAX).then(|| current.saturating_add(amount))
        });
    }

    fn cell(
        &self,
        class: StoreOperationClass,
        outcome: StoreOperationOutcome,
    ) -> &StoreOperationCell {
        &self.cells[class.index() * StoreOperationOutcome::ALL.len() + outcome.index()]
    }

    fn record(
        &self,
        class: StoreOperationClass,
        outcome: StoreOperationOutcome,
        elapsed: Duration,
    ) {
        let elapsed_nanos = elapsed.as_nanos().min(u128::from(u64::MAX)) as u64;
        let cell = self.cell(class, outcome);
        Self::saturating_add(&cell.count, 1);
        Self::saturating_add(&cell.elapsed_nanos, elapsed_nanos);
        if let Some(index) = STORE_OPERATION_BUCKETS
            .iter()
            .position(|(upper, _)| elapsed_nanos <= *upper)
        {
            Self::saturating_add(&cell.buckets[index], 1);
        }
    }

    /// Attribute one completed operation by its method label: to the current
    /// HTTP request when there is one, otherwise to the background table; and,
    /// for the membership manager's operations, to the membership table too.
    fn attribute(
        &self,
        class: StoreOperationClass,
        method: &'static str,
        elapsed: Duration,
        membership: bool,
    ) {
        if !super::record_http_store_operation(class.index(), method, elapsed) {
            self.background
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_capped(method, class.index(), MAX_ATTRIBUTED_METHODS);
        }
        if membership {
            self.membership
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_capped(method, class.index(), MAX_ATTRIBUTED_METHODS);
        }
    }

    fn fold_background(&self, methods: &[(&'static str, [u64; 3])]) {
        let mut table = self
            .background
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (method, counts) in methods {
            for (class, count) in counts.iter().enumerate() {
                if *count > 0 {
                    table.record_capped_n(method, class, *count, MAX_ATTRIBUTED_METHODS);
                }
            }
        }
    }

    fn background_snapshot(&self) -> Vec<(&'static str, [u64; 3])> {
        Self::method_table_snapshot(&self.background)
    }

    fn membership_snapshot(&self) -> Vec<(&'static str, [u64; 3])> {
        Self::method_table_snapshot(&self.membership)
    }

    fn method_table_snapshot(
        table: &Mutex<super::MethodOperationCounts>,
    ) -> Vec<(&'static str, [u64; 3])> {
        table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_method
            .iter()
            .map(|(method, counts)| (*method, *counts))
            .collect()
    }

    fn render_method_family(
        out: &mut String,
        family: &str,
        help: &str,
        methods: &[(&'static str, [u64; 3])],
    ) {
        use std::fmt::Write;

        let _ = writeln!(out, "# HELP {family} {help}");
        let _ = writeln!(out, "# TYPE {family} counter");
        for (method, counts) in methods {
            for class in StoreOperationClass::ALL {
                let count = counts[class.index()];
                if count == 0 {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "{family}{{class=\"{}\",method=\"{method}\"}} {count}",
                    class.label(),
                );
            }
        }
    }

    fn render(&self) -> String {
        use std::fmt::Write;

        let mut out = String::from(
            "# HELP plurx_store_operation_seconds Latency of the counted replicated operations (see plurx_store_operations_total) by consistency class and outcome.\n\
             # TYPE plurx_store_operation_seconds histogram\n",
        );
        for class in StoreOperationClass::ALL {
            for outcome in StoreOperationOutcome::ALL {
                let cell = self.cell(class, outcome);
                let mut cumulative = 0_u64;
                for (index, (_, upper)) in STORE_OPERATION_BUCKETS.iter().enumerate() {
                    cumulative =
                        cumulative.saturating_add(cell.buckets[index].load(Ordering::Relaxed));
                    let _ = writeln!(
                        out,
                        "plurx_store_operation_seconds_bucket{{class=\"{}\",outcome=\"{}\",le=\"{}\"}} {}",
                        class.label(),
                        outcome.label(),
                        upper,
                        cumulative,
                    );
                }
                let count = cell.count.load(Ordering::Relaxed);
                let _ = writeln!(
                    out,
                    "plurx_store_operation_seconds_bucket{{class=\"{}\",outcome=\"{}\",le=\"+Inf\"}} {}",
                    class.label(),
                    outcome.label(),
                    count,
                );
                let elapsed_nanos = cell.elapsed_nanos.load(Ordering::Relaxed);
                let seconds = elapsed_nanos as f64 / 1_000_000_000.0;
                let _ = writeln!(
                    out,
                    "plurx_store_operation_seconds_sum{{class=\"{}\",outcome=\"{}\"}} {seconds:.9}",
                    class.label(),
                    outcome.label(),
                );
                let _ = writeln!(
                    out,
                    "plurx_store_operation_seconds_count{{class=\"{}\",outcome=\"{}\"}} {count}",
                    class.label(),
                    outcome.label(),
                );
            }
        }
        out.push_str(
            "# HELP plurx_store_operations_total Replicated operations by consistency class and outcome: every Store operation (TimedClient) and every operation of the counted client (the cluster membership manager, the 2 Hz quorum watermark sampler, the Source dispatch guard provisioning). Not counted: start-up only work (Store schema installation and bootstrap, the voter start-up catch-up watermark) and Hiqlite's own Raft traffic. Once its request scope is no longer held, each counted operation is also counted by method in exactly one of plurx_http_store_operations_by_method_total (or its dropped counter) and plurx_background_store_operations_by_method_total.\n\
             # TYPE plurx_store_operations_total counter\n",
        );
        for class in StoreOperationClass::ALL {
            for outcome in StoreOperationOutcome::ALL {
                let count = self.cell(class, outcome).count.load(Ordering::Relaxed);
                let _ = writeln!(
                    out,
                    "plurx_store_operations_total{{class=\"{}\",outcome=\"{}\"}} {count}",
                    class.label(),
                    outcome.label(),
                );
            }
        }
        Self::render_method_family(
            &mut out,
            "plurx_background_store_operations_by_method_total",
            "Counted replicated operations issued outside an HTTP request scope (background loops, timers, workers, the cluster membership manager's own tasks, the quorum watermark sampler), by the method that issued them. A task spawned from a request without spawn_in_http_store_scope lands here, and so does a scope made outside any request, when its last holder finishes. Series exist only for methods that have run; past the method cap the rest count under method=\"other\".",
            &self.background_snapshot(),
        );
        Self::render_method_family(
            &mut out,
            "plurx_cluster_membership_operations_by_method_total",
            "Replicated operations the cluster membership manager issued (SQL reads, writes, transactions and quorum watermarks), by the function that issued them, inside or outside an HTTP request scope. Each is also counted in plurx_store_operations_total and in one of the HTTP or background by-method families.",
            &self.membership_snapshot(),
        );
        out
    }
}

static STORE_OPERATION_METRICS: LazyLock<StoreOperationMetrics> =
    LazyLock::new(StoreOperationMetrics::default);

/// Only this exact unordered pair is the production takeover switch poll.
/// No SQL text or caller-supplied label participates in attribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthorityReadScope {
    Unattributed,
    TakeoverSettings,
}

impl AuthorityReadScope {
    fn settings_pair(first: &str, second: &str) -> Self {
        if (first == keys::CLUSTER_MEDIA_POOL_ENABLED
            && second == keys::CLUSTER_SESSION_TAKEOVER_ENABLED)
            || (second == keys::CLUSTER_MEDIA_POOL_ENABLED
                && first == keys::CLUSTER_SESSION_TAKEOVER_ENABLED)
        {
            Self::TakeoverSettings
        } else {
            Self::Unattributed
        }
    }

    fn metrics(
        self,
        metrics: &TakeoverAuthorityReadMetrics,
    ) -> Option<&TakeoverAuthorityReadMetrics> {
        match self {
            Self::Unattributed => None,
            Self::TakeoverSettings => Some(metrics),
        }
    }
}

#[derive(Default)]
struct TakeoverAuthorityReadMetrics {
    started: AtomicU64,
    outcomes: [AtomicU64; 3],
}

impl TakeoverAuthorityReadMetrics {
    fn render(&self) -> String {
        use std::fmt::Write;

        let mut out = format!(
            "# HELP plurx_takeover_settings_authority_reads_started_total Replicated takeover settings read attempts started, including retries and in-flight attempts.\n\
             # TYPE plurx_takeover_settings_authority_reads_started_total counter\n\
             plurx_takeover_settings_authority_reads_started_total {}\n\
             # HELP plurx_takeover_settings_authority_reads_total Replicated takeover settings read attempts by terminal outcome.\n\
             # TYPE plurx_takeover_settings_authority_reads_total counter\n",
            self.started.load(Ordering::Relaxed),
        );
        for outcome in StoreOperationOutcome::ALL {
            let _ = writeln!(
                out,
                "plurx_takeover_settings_authority_reads_total{{outcome=\"{}\"}} {}",
                outcome.label(),
                self.outcomes[outcome.index()].load(Ordering::Relaxed),
            );
        }
        out
    }
}

struct TakeoverAuthorityReadAttempt<'a> {
    metrics: &'a TakeoverAuthorityReadMetrics,
    completed: bool,
}

impl<'a> TakeoverAuthorityReadAttempt<'a> {
    fn start(metrics: &'a TakeoverAuthorityReadMetrics) -> Self {
        StoreOperationMetrics::saturating_add(&metrics.started, 1);
        Self {
            metrics,
            completed: false,
        }
    }

    fn complete(mut self, outcome: StoreOperationOutcome) {
        StoreOperationMetrics::saturating_add(&self.metrics.outcomes[outcome.index()], 1);
        self.completed = true;
    }
}

impl Drop for TakeoverAuthorityReadAttempt<'_> {
    fn drop(&mut self) {
        if !self.completed {
            StoreOperationMetrics::saturating_add(
                &self.metrics.outcomes[StoreOperationOutcome::Cancelled.index()],
                1,
            );
        }
    }
}

static TAKEOVER_AUTHORITY_READ_METRICS: LazyLock<TakeoverAuthorityReadMetrics> =
    LazyLock::new(TakeoverAuthorityReadMetrics::default);
static STORE_VALIDATION_REFUSALS: AtomicU64 = AtomicU64::new(0);

// The named P2f runner needs a production-equivalent control arm without
// maintaining or rebuilding a historical binary. This switch exists only in
// the cluster validation build; shipped binaries compile the instrumented path
// unconditionally and expose no runtime way to disable their metrics.
#[cfg(feature = "cluster-read-cost-validation")]
static STORE_OPERATION_INSTRUMENTATION_ENABLED: AtomicBool = AtomicBool::new(true);

#[cfg(feature = "cluster-read-cost-validation")]
#[doc(hidden)]
pub fn validation_set_store_operation_instrumentation(enabled: bool) {
    STORE_OPERATION_INSTRUMENTATION_ENABLED.store(enabled, Ordering::Relaxed);
}

#[cfg(feature = "cluster-read-cost-validation")]
#[doc(hidden)]
#[must_use]
pub fn validation_store_operation_instrumentation_enabled() -> bool {
    STORE_OPERATION_INSTRUMENTATION_ENABLED.load(Ordering::Relaxed)
}

#[cfg(feature = "cluster-read-cost-validation")]
#[doc(hidden)]
#[must_use]
pub fn validation_store_operation_metric_count() -> u64 {
    STORE_OPERATION_METRICS
        .cells
        .iter()
        .fold(0_u64, |total, cell| {
            total.saturating_add(cell.count.load(Ordering::Relaxed))
        })
}

struct StoreOperationTimer {
    metrics: &'static StoreOperationMetrics,
    class: StoreOperationClass,
    /// The Store method that issued the operation (`&'static`, so a metric
    /// label can never be built from SQL text or a request value).
    method: &'static str,
    /// Issued by the cluster membership manager's client.
    membership: bool,
    started_at: Instant,
    completed: bool,
}

impl StoreOperationTimer {
    fn start(
        metrics: &'static StoreOperationMetrics,
        class: StoreOperationClass,
        method: &'static str,
    ) -> Self {
        Self {
            metrics,
            class,
            method,
            membership: false,
            started_at: Instant::now(),
            completed: false,
        }
    }

    fn complete(mut self, outcome: StoreOperationOutcome) {
        let elapsed = self.started_at.elapsed();
        self.metrics.record(self.class, outcome, elapsed);
        self.metrics
            .attribute(self.class, self.method, elapsed, self.membership);
        self.completed = true;
    }
}

impl Drop for StoreOperationTimer {
    fn drop(&mut self) {
        if !self.completed {
            let elapsed = self.started_at.elapsed();
            self.metrics
                .record(self.class, StoreOperationOutcome::Cancelled, elapsed);
            self.metrics
                .attribute(self.class, self.method, elapsed, self.membership);
        }
    }
}

async fn time_store_operation<T>(
    metrics: &'static StoreOperationMetrics,
    class: StoreOperationClass,
    method: &'static str,
    operation: impl Future<Output = Result<T, StoreError>>,
    successful: impl FnOnce(&T) -> bool,
) -> Result<T, StoreError> {
    #[cfg(feature = "cluster-read-cost-validation")]
    {
        time_store_operation_controlled(
            metrics,
            class,
            method,
            operation,
            successful,
            validation_store_operation_instrumentation_enabled(),
        )
        .await
    }
    #[cfg(not(feature = "cluster-read-cost-validation"))]
    {
        let timer = StoreOperationTimer::start(metrics, class, method);
        let result = operation.await;
        timer.complete(match result.as_ref() {
            Ok(value) if successful(value) => StoreOperationOutcome::Ok,
            Ok(_) | Err(_) => StoreOperationOutcome::Error,
        });
        result
    }
}

/// Time one operation of a [`super::CountedClient`]: the membership manager's
/// replicated client, or the store's own raw-client provisioning that shares
/// a helper with it. It records into the same process-wide class counters and
/// latency histogram as every `TimedClient` operation and is attributed by
/// `label` the same way; `membership` also counts it in the membership table.
/// It adds no timeout, retry or validation: the caller's I/O is unchanged.
pub(super) async fn time_counted_operation<T, E>(
    class: StoreOperationClass,
    label: &'static str,
    membership: bool,
    operation: impl Future<Output = Result<T, E>>,
    successful: impl FnOnce(&T) -> bool,
) -> Result<T, E> {
    #[cfg(feature = "cluster-read-cost-validation")]
    if !validation_store_operation_instrumentation_enabled() {
        return operation.await;
    }
    time_counted_operation_with(
        &STORE_OPERATION_METRICS,
        class,
        label,
        membership,
        operation,
        successful,
    )
    .await
}

async fn time_counted_operation_with<T, E>(
    metrics: &'static StoreOperationMetrics,
    class: StoreOperationClass,
    label: &'static str,
    membership: bool,
    operation: impl Future<Output = Result<T, E>>,
    successful: impl FnOnce(&T) -> bool,
) -> Result<T, E> {
    let mut timer = StoreOperationTimer::start(metrics, class, label);
    timer.membership = membership;
    let result = operation.await;
    timer.complete(match result.as_ref() {
        Ok(value) if successful(value) => StoreOperationOutcome::Ok,
        Ok(_) | Err(_) => StoreOperationOutcome::Error,
    });
    result
}

/// Replicated operations issued outside any HTTP request scope, by the method
/// label that issued them, sorted by label; each entry is `(method, [local,
/// authority, write])`. With the request split, which a request folds into
/// `plurx_http_store_operations_by_method_total` when its last holder is
/// dropped, every counted operation in `plurx_store_operations_total` is in
/// exactly one of the two; one in a scope still held (a request or a task it
/// spawned that has not finished) is in neither yet. Operations that never
/// reach a counted client are in none of them: see the
/// `plurx_store_operations_total` HELP text.
#[must_use]
pub fn background_store_operations_by_method() -> Vec<(&'static str, [u64; 3])> {
    STORE_OPERATION_METRICS.background_snapshot()
}

/// Fold a request scope's by-method counts, which no route claimed, into
/// the background table: the scope was made outside any HTTP request.
pub(super) fn fold_into_background(methods: &[(&'static str, [u64; 3])]) {
    STORE_OPERATION_METRICS.fold_background(methods);
}

/// The cluster membership manager's replicated operations by the function
/// that issued them, in [`background_store_operations_by_method`]'s shape.
#[must_use]
pub fn cluster_membership_operations_by_method() -> Vec<(&'static str, [u64; 3])> {
    STORE_OPERATION_METRICS.membership_snapshot()
}

/// Drive the exact production Store-operation timer from an HTTP integration
/// test without constructing a Raft client. Unlike the old counter hook this
/// runs the same completion path every `TimedClient` query/execute uses, so a
/// route test proves the request-local scope reaches the physical-operation
/// recorder rather than merely seeding the resulting array.
#[doc(hidden)]
pub async fn validation_time_http_store_operation(class_index: usize) {
    let class = match class_index {
        0 => StoreOperationClass::LocalRead,
        1 => StoreOperationClass::AuthorityRead,
        2 => StoreOperationClass::Write,
        _ => panic!("Store operation class index must be fixed"),
    };
    time_store_operation(
        &STORE_OPERATION_METRICS,
        class,
        "validation_time_http_store_operation",
        async { Ok::<_, StoreError>(()) },
        |_| true,
    )
    .await
    .expect("validation operation succeeds");
}

#[cfg(feature = "cluster-read-cost-validation")]
async fn time_store_operation_controlled<T>(
    metrics: &'static StoreOperationMetrics,
    class: StoreOperationClass,
    method: &'static str,
    operation: impl Future<Output = Result<T, StoreError>>,
    successful: impl FnOnce(&T) -> bool,
    enabled: bool,
) -> Result<T, StoreError> {
    if !enabled {
        return operation.await;
    }
    let timer = StoreOperationTimer::start(metrics, class, method);
    let result = operation.await;
    timer.complete(match result.as_ref() {
        Ok(value) if successful(value) => StoreOperationOutcome::Ok,
        Ok(_) | Err(_) => StoreOperationOutcome::Error,
    });
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthorityReadRetry {
    Timeout,
    QuorumUnavailable,
}

fn authority_read_retry<T>(result: &Result<T, StoreError>) -> Option<AuthorityReadRetry> {
    match result {
        Err(StoreError::Database(message)) if message == REPLICATED_STORE_TIMEOUT => {
            Some(AuthorityReadRetry::Timeout)
        }
        Err(StoreError::Database(message))
            if message.starts_with("CheckIsLeaderError:")
                && message.contains("not enough for a quorum") =>
        {
            Some(AuthorityReadRetry::QuorumUnavailable)
        }
        _ => None,
    }
}

fn authority_quorum_retry_delay(failure: u32) -> Duration {
    let exponent = failure.saturating_sub(1).min(3);
    let backoff = (AUTHORITY_QUORUM_RETRY_INITIAL_DELAY * (1_u32 << exponent))
        .min(AUTHORITY_QUORUM_RETRY_MAX_BACKOFF);
    let mut random = [0_u8; 1];
    let jitter = getrandom::getrandom(&mut random)
        .map(|()| {
            Duration::from_millis(u64::from(
                random[0] % AUTHORITY_QUORUM_RETRY_JITTER_RANGE_MILLIS,
            ))
        })
        .unwrap_or_default();
    (backoff + jitter).min(AUTHORITY_QUORUM_RETRY_MAX_DELAY)
}

fn is_replicated_store_timeout<T>(result: &Result<T, StoreError>) -> bool {
    matches!(
        result,
        Err(StoreError::Database(message)) if message == REPLICATED_STORE_TIMEOUT
    )
}

async fn time_scoped_authority_read_with_retry<T, F, Fut>(
    metrics: &'static StoreOperationMetrics,
    method: &'static str,
    scope: Option<&TakeoverAuthorityReadMetrics>,
    mut operation: F,
) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, StoreError>>,
{
    let mut timeout_failures = 0_usize;
    let mut quorum_failures = 0_u32;
    let mut quorum_recovery_deadline = None;
    let mut last_quorum_message = None;
    loop {
        let attempt = async {
            // Start at first poll, not logical invocation or completion. Every
            // retry is another attempt; dropping an in-flight attempt keeps
            // its start and records cancellation without awaiting store I/O.
            let scoped_attempt = scope.map(TakeoverAuthorityReadAttempt::start);
            let result = time_store_operation(
                metrics,
                StoreOperationClass::AuthorityRead,
                method,
                operation(),
                |_| true,
            )
            .await;
            if let Some(scoped_attempt) = scoped_attempt {
                scoped_attempt.complete(if result.is_ok() {
                    StoreOperationOutcome::Ok
                } else {
                    StoreOperationOutcome::Error
                });
            }
            result
        };
        let result = if let Some(deadline) = quorum_recovery_deadline {
            match tokio::time::timeout_at(deadline, attempt).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(StoreError::Database(
                        last_quorum_message
                            .expect("a quorum deadline always retains its triggering error"),
                    ));
                }
            }
        } else {
            attempt.await
        };
        let Some(retry) = authority_read_retry(&result) else {
            return result;
        };
        let delay = match retry {
            AuthorityReadRetry::Timeout => {
                timeout_failures += 1;
                if timeout_failures == AUTHORITY_READ_TIMEOUT_MAX_ATTEMPTS {
                    return result;
                }
                AUTHORITY_READ_TIMEOUT_RETRY_DELAY
            }
            AuthorityReadRetry::QuorumUnavailable => {
                quorum_failures += 1;
                let Err(StoreError::Database(message)) = &result else {
                    unreachable!("quorum-unavailable classification requires a database error")
                };
                last_quorum_message = Some(message.clone());
                quorum_recovery_deadline.get_or_insert_with(|| {
                    tokio::time::Instant::now() + AUTHORITY_QUORUM_RECOVERY_BUDGET
                });
                authority_quorum_retry_delay(quorum_failures)
            }
        };
        if quorum_recovery_deadline
            .is_some_and(|deadline| tokio::time::Instant::now() + delay >= deadline)
        {
            return result;
        }
        tracing::warn!(
            ?retry,
            timeout_failures,
            quorum_failures,
            delay_ms = delay.as_millis(),
            "transient replicated authority read failed; retrying"
        );
        tokio::time::sleep(delay).await;
    }
}

/// Retry one exact-state mutation only while the client reports its bounded
/// per-attempt deadline.
///
/// A timed-out consensus request is ambiguous: it may still have committed.
/// Callers must therefore supply an operation whose repeated execution writes
/// byte-for-byte equivalent durable state. Five three-second attempts plus
/// the four short delays stay inside the accepted sixteen-second
/// leader-election and stream-reconnect recovery window without relaxing
/// [`STORE_TIMEOUT`] for any other call.
async fn time_idempotent_write_with_retry<T, F, Fut>(
    metrics: &'static StoreOperationMetrics,
    method: &'static str,
    mut operation: F,
) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, StoreError>>,
{
    for attempt in 1..=IDEMPOTENT_WRITE_MAX_ATTEMPTS {
        let result = time_store_operation(
            metrics,
            StoreOperationClass::Write,
            method,
            operation(),
            |_| true,
        )
        .await;
        if !is_replicated_store_timeout(&result) || attempt == IDEMPOTENT_WRITE_MAX_ATTEMPTS {
            return result;
        }
        tracing::warn!(
            attempt,
            max_attempts = IDEMPOTENT_WRITE_MAX_ATTEMPTS,
            "idempotent replicated write timed out; retrying exact state"
        );
        tokio::time::sleep(IDEMPOTENT_WRITE_RETRY_DELAY).await;
    }
    unreachable!("the bounded idempotent-write retry loop always returns")
}

/// Render fixed-cardinality process metrics for all replicated Store calls.
///
/// SQLite mode leaves these series at zero. Rendering reads only atomics and
/// cannot execute or wait on the Store operation it describes.
pub fn prometheus_store_operations() -> String {
    use std::fmt::Write;

    let mut out = STORE_OPERATION_METRICS.render();
    out.push_str(&TAKEOVER_AUTHORITY_READ_METRICS.render());
    out.push_str(
        "# HELP plurx_store_validation_refusals_total Replicated statements refused before store I/O.\n\
         # TYPE plurx_store_validation_refusals_total counter\n",
    );
    let _ = writeln!(
        out,
        "plurx_store_validation_refusals_total {}",
        STORE_VALIDATION_REFUSALS.load(Ordering::Relaxed)
    );
    out
}

/// The only application-facing path to hiqlite. Keeping the timeout at this
/// boundary prevents new catalogue or durable-store calls from accidentally
/// waiting forever on a wedged leader.
#[derive(Clone)]
pub(super) struct TimedClient {
    inner: TimedClientInner,
    /// Read-your-write for the applied view: every write whose SQL may
    /// change `settings` raises the settings floor here, at the one path
    /// every replicated write takes, so no store method can be missed.
    facts: super::applied_view::SettingsWriteFloor,
    #[cfg(feature = "cluster-read-cost-validation")]
    operations: Arc<OperationCounters>,
}

#[derive(Clone)]
enum TimedClientInner {
    Connected(Client),
    #[cfg(test)]
    Disconnected,
    #[cfg(test)]
    InjectedConsistentRead(Arc<InjectedConsistentRead>),
}

/// Replace only consistent-query I/O in the production settings-pair path.
/// The isolated sink receives real attempt increments, never seeded counts.
#[cfg(test)]
struct InjectedConsistentRead {
    outcomes: Mutex<std::collections::VecDeque<InjectedConsistentReadOutcome>>,
    calls: Mutex<Vec<(String, Params)>>,
    metrics: TakeoverAuthorityReadMetrics,
}

#[cfg(test)]
enum InjectedConsistentReadOutcome {
    Timeout,
    Error(&'static str),
    Empty,
}

impl TimedClient {
    fn new(client: Client) -> Self {
        Self {
            inner: TimedClientInner::Connected(client),
            facts: super::applied_view::SettingsWriteFloor::detached(),
            #[cfg(feature = "cluster-read-cost-validation")]
            operations: Arc::new(OperationCounters::default()),
        }
    }

    /// This process's settings floor, shared with the applied view built
    /// over this store (`docs/streaming/PLAYBACK-START-E1-BUILD.md` §4.3).
    pub(super) fn settings_write_floor(&self) -> super::applied_view::SettingsWriteFloor {
        self.facts.clone()
    }

    /// Arm the write floors for one write: `written` is which of the floored
    /// tables (`settings`, `files`) any of its statements may write, directly,
    /// through a trigger or by a cascade. See
    /// [`super::applied_view::SettingsWriteFloor::arm`] for when they rise.
    fn write_floors(&self, written: WrittenTables) -> super::applied_view::WriteFloorGuard {
        self.facts.guard(written)
    }

    fn inner(&self) -> &Client {
        match &self.inner {
            TimedClientInner::Connected(client) => client,
            #[cfg(test)]
            TimedClientInner::Disconnected => {
                panic!("validation test attempted hiqlite I/O")
            }
            #[cfg(test)]
            TimedClientInner::InjectedConsistentRead(_) => {
                panic!("injected consistent-read client attempted unrelated hiqlite I/O")
            }
        }
    }

    /// Whether this client reads an applied replica in this process (an
    /// embedded voter or learner). A remote client has none; neither do the
    /// test-only clients, which must not reach hiqlite at all.
    pub(super) fn has_local_replica(&self) -> bool {
        match &self.inner {
            TimedClientInner::Connected(client) => client.local_db_applied_mark().is_ok(),
            #[cfg(test)]
            TimedClientInner::Disconnected | TimedClientInner::InjectedConsistentRead(_) => false,
        }
    }

    /// Wait until this process's replica has applied everything the cluster had
    /// committed when the call began, so a local read that follows sees every
    /// write acknowledged before it. A client without a replica here has
    /// nothing to wait for.
    pub(super) async fn catch_up_local_replica(
        &self,
        method: &'static str,
    ) -> Result<(), StoreError> {
        if !self.has_local_replica() {
            return Ok(());
        }
        let mark = self
            .inner()
            .local_db_applied_mark()
            .map_err(database_error)?;
        time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::AuthorityRead,
            method,
            async {
                tokio::time::timeout(
                    LOCAL_CATCH_UP_LIMIT,
                    timeout_store(async {
                        let committed = self.inner().db_quorum_watermark().await?.committed_index;
                        while mark.applied_index() < committed {
                            tokio::time::sleep(LOCAL_CATCH_UP_POLL).await;
                        }
                        Ok::<_, hiqlite::Error>(())
                    }),
                )
                .await
                .unwrap_or_else(|_| Err(StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned())))
            },
            |()| true,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    pub(super) fn dvr_trial_membership(&self) -> Option<hiqlite::LocalDbRaftMetrics> {
        match &self.inner {
            TimedClientInner::Connected(client) => client.local_db_raft_metrics().ok(),
            #[cfg(test)]
            TimedClientInner::Disconnected | TimedClientInner::InjectedConsistentRead(_) => None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn dvr_trial_watch(&self) -> Option<hiqlite::AppliedWatch> {
        let applied = self.inner().local_db_applied_mark().ok()?;
        let [recordings, rules] = super::applied_view::DVR_TRIAL_WATCH_TABLES;
        let watch = applied.watch(&[applied.slot(recordings)?, applied.slot(rules)?]);
        watch.trusted().then_some(watch)
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn try_hold_local_singleton_write_authority(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<Option<::hiqlite::LocalSingletonWriteAuthority>, StoreError> {
        if !self.has_local_replica() {
            return Ok(None);
        }
        self.inner()
            .try_hold_local_singleton_write_authority(deadline)
            .await
            .map_err(database_error)
    }

    fn token_image_source(&self) -> Option<crate::store::TokenProofSource> {
        match &self.inner {
            TimedClientInner::Connected(client) => {
                let mark = client.local_db_applied_mark().ok()?;
                let local = client.local_db_raft_metrics().ok()?;
                Some(crate::store::TokenProofSource::local(mark, local))
            }
            #[cfg(test)]
            TimedClientInner::Disconnected | TimedClientInner::InjectedConsistentRead(_) => None,
        }
    }

    fn takeover_authority_read_metrics(&self) -> &TakeoverAuthorityReadMetrics {
        #[cfg(test)]
        if let TimedClientInner::InjectedConsistentRead(io) = &self.inner {
            return &io.metrics;
        }
        &TAKEOVER_AUTHORITY_READ_METRICS
    }

    pub(super) async fn query_consistent_map<T, S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
        S: Into<Cow<'static, str>>,
    {
        self.query_consistent_map_scoped(method, sql, params, AuthorityReadScope::Unattributed)
            .await
    }

    /// Preserve typed optional-schema failures before timeout_store erases the
    /// vendor enum. None requests ONE baseline-only full planning read; every
    /// unrelated failure keeps ordinary authority-read timeout/retry semantics.
    pub(super) async fn query_planning_map<T>(
        &self,
        method: &'static str,
        sql: String,
        params: hiqlite::Params,
    ) -> Result<Option<Vec<T>>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
    {
        validate_sql(&sql)?;
        time_scoped_authority_read_with_retry(
            &STORE_OPERATION_METRICS,
            method,
            AuthorityReadScope::Unattributed.metrics(self.takeover_authority_read_metrics()),
            || async {
                #[cfg(feature = "cluster-read-cost-validation")]
                self.operations
                    .consistent_query_calls
                    .fetch_add(1, Ordering::Relaxed);
                timeout_store(async {
                    match self
                        .inner()
                        // authority: retain the typed optional-schema error for a whole-snapshot retry.
                        .query_consistent_map(sql.clone(), params.clone())
                        .await
                    {
                        Ok(rows) => Ok(Some(rows)),
                        Err(error)
                            if super::planning_capacity::hiqlite_missing_optional(&error, &sql) =>
                        {
                            Ok(None)
                        }
                        Err(error) => Err(error),
                    }
                })
                .await
            },
        )
        .await
    }

    async fn query_consistent_map_scoped<T, S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
        scope: AuthorityReadScope,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
        S: Into<Cow<'static, str>>,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        time_scoped_authority_read_with_retry(
            &STORE_OPERATION_METRICS,
            method,
            scope.metrics(self.takeover_authority_read_metrics()),
            || async {
                #[cfg(feature = "cluster-read-cost-validation")]
                self.operations
                    .consistent_query_calls
                    .fetch_add(1, Ordering::Relaxed);
                #[cfg(test)]
                if let TimedClientInner::InjectedConsistentRead(io) = &self.inner {
                    io.calls
                        .lock()
                        .expect("injected I/O calls lock")
                        .push((sql.to_string(), params.clone()));
                    let outcome = io
                        .outcomes
                        .lock()
                        .expect("injected I/O outcomes lock")
                        .pop_front()
                        .expect("unexpected additional physical attempt");
                    return timeout_store(async {
                        match outcome {
                            InjectedConsistentReadOutcome::Timeout => {
                                tokio::time::sleep(STORE_TIMEOUT + Duration::from_secs(1)).await;
                                Ok(Vec::<T>::new())
                            }
                            InjectedConsistentReadOutcome::Error(error) => Err(error),
                            InjectedConsistentReadOutcome::Empty => Ok(Vec::new()),
                        }
                    })
                    .await;
                }
                timeout_store(
                    self.inner()
                        .query_consistent_map(sql.clone(), params.clone()),
                )
                .await
            },
        )
        .await
    }

    pub(super) async fn query_map<T, S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
        S: Into<Cow<'static, str>>,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        self.time_local_query(method, self.inner().query_map(sql, params))
            .await
    }

    pub(super) async fn query_local_planning_map<T>(
        &self,
        method: &'static str,
        sql: String,
        fallback: String,
        params: hiqlite::Params,
    ) -> Result<Vec<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
    {
        validate_sql(&sql)?;
        let result = self
            .time_local_query(method, async {
                match self.inner().query_map(sql.clone(), params.clone()).await {
                    Ok(rows) => Ok(Some(rows)),
                    Err(error)
                        if super::planning_capacity::hiqlite_missing_optional(&error, &sql) =>
                    {
                        Ok(None)
                    }
                    Err(error) => Err(error),
                }
            })
            .await?;
        match result {
            Some(rows) => Ok(rows),
            None => self.query_map(method, fallback, params).await,
        }
    }

    async fn time_local_query<T>(
        &self,
        method: &'static str,
        operation: impl std::future::Future<Output = Result<T, hiqlite::Error>>,
    ) -> Result<T, StoreError> {
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations
            .non_consistent_query_calls
            .fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "cluster-read-cost-validation")]
        if self
            .operations
            .fail_next_non_consistent_query
            .swap(false, Ordering::Relaxed)
        {
            return Err(StoreError::Task(
                "injected bounded-replica query failure".to_owned(),
            ));
        }
        time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::LocalRead,
            method,
            timeout_store(operation),
            |_| true,
        )
        .await
    }

    pub(super) async fn execute<S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError>
    where
        S: Into<Cow<'static, str>>,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().execute(sql, params)),
            |_| true,
        )
        .await;
        drop(floors);
        result
    }

    /// [`Self::execute`] that also returns the committed entry's Raft log
    /// index when the leader reported it (see [`hiqlite::WriteAck`]).
    pub(super) async fn execute_acked<S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<hiqlite::WriteAck<usize>, StoreError>
    where
        S: Into<Cow<'static, str>>,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().execute_acked(sql, params)),
            |_| true,
        )
        .await;
        drop(floors);
        result
    }

    pub(super) async fn execute_idempotent<S>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError>
    where
        S: Into<Cow<'static, str>>,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        // The arm is client-wide, but only the activation confirmation is
        // under contract here. Scoping it to that statement keeps an unrelated
        // idempotent write (settings upserts share this path) from stealing the
        // injection and failing the contract for the wrong reason.
        #[cfg(feature = "cluster-read-cost-validation")]
        let injectable = sql.contains("UPDATE media_sessions");
        let result = time_idempotent_write_with_retry(&STORE_OPERATION_METRICS, method, || {
            #[cfg(feature = "cluster-read-cost-validation")]
            self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
            let operation = timeout_store(self.inner().execute(sql.clone(), params.clone()));
            async move {
                let result = operation.await;
                #[cfg(feature = "cluster-read-cost-validation")]
                if result.is_ok()
                    && injectable
                    && self
                        .operations
                        .fail_next_idempotent_write_after_commit
                        .swap(false, Ordering::Relaxed)
                {
                    return Err(StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()));
                }
                result
            }
        })
        .await;
        drop(floors);
        result
    }

    /// Retain the existing timeout recovery contract for the one exact-state
    /// activation confirmation, while each attempt uses guarded layout dispatch.
    pub(super) async fn source_layout_idempotent<F, Fut>(
        &self,
        method: &'static str,
        mut operation: F,
    ) -> Result<usize, StoreError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<usize, StoreError>>,
    {
        time_idempotent_write_with_retry(&STORE_OPERATION_METRICS, method, || {
            let operation = operation();
            async move {
                let result = operation.await;
                #[cfg(feature = "cluster-read-cost-validation")]
                if result.is_ok()
                    && self
                        .operations
                        .fail_next_idempotent_write_after_commit
                        .swap(false, Ordering::Relaxed)
                {
                    return Err(StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()));
                }
                result
            }
        })
        .await
    }

    pub(super) async fn execute_returning_map<S, T>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<Vec<Result<T, hiqlite::Error>>, StoreError>
    where
        S: Into<Cow<'static, str>>,
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().execute_returning_map(sql, params)),
            |rows| rows.iter().all(Result::is_ok),
        )
        .await;
        drop(floors);
        result
    }

    /// [`Self::execute_returning_map`] that also returns the committed
    /// entry's Raft log index when the leader reported it.
    pub(super) async fn execute_returning_map_acked<S, T>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<hiqlite::WriteAck<Vec<Result<T, hiqlite::Error>>>, StoreError>
    where
        S: Into<Cow<'static, str>>,
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().execute_returning_map_acked(sql, params)),
            |ack| ack.result.iter().all(Result::is_ok),
        )
        .await;
        drop(floors);
        result
    }

    pub(super) async fn execute_returning_map_one<S, T>(
        &self,
        method: &'static str,
        sql: S,
        params: hiqlite::Params,
    ) -> Result<T, StoreError>
    where
        S: Into<Cow<'static, str>>,
        T: for<'a, 'r> From<&'a mut hiqlite::Row<'r>> + Send + 'static,
    {
        let sql = sql.into();
        validate_sql(&sql)?;
        let floors = self.write_floors(WrittenTables::of(&sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().execute_returning_map_one(sql, params)),
            |_| true,
        )
        .await;
        drop(floors);
        result
    }

    pub(super) async fn txn<C, Q>(
        &self,
        method: &'static str,
        statements: Q,
    ) -> Result<Vec<Result<usize, hiqlite::Error>>, StoreError>
    where
        Q: IntoIterator<Item = (C, hiqlite::Params)>,
        C: Into<Cow<'static, str>>,
    {
        let statements = statements
            .into_iter()
            .map(|(sql, params)| (sql.into(), params))
            .collect::<Vec<_>>();
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let floors = self.write_floors(WrittenTables::any(
            statements.iter().map(|(sql, _)| sql.as_ref()),
        ));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().txn(statements)),
            |results| results.iter().all(Result::is_ok),
        )
        .await;
        drop(floors);
        result
    }

    /// A certificate is inspected before converting a vendor error into a
    /// StoreError. None proves a first-layout-guard failure and explicit rollback.
    pub(super) async fn txn_source_layout_attempt(
        &self,
        method: &'static str,
        statements: Vec<(String, hiqlite::Params)>,
    ) -> Result<Option<Vec<Result<usize, hiqlite::Error>>>, StoreError> {
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let floors = self.write_floors(WrittenTables::any(
            statements.iter().map(|(sql, _)| sql.as_ref()),
        ));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(async {
                match self.inner().txn(statements).await {
                    Err(error) if error.is_source_layout_guard_rollback() => Ok(None),
                    result => result.map(Some),
                }
            }),
            |result| {
                result
                    .as_ref()
                    .is_none_or(|rows| rows.iter().all(Result::is_ok))
            },
        )
        .await;
        drop(floors);
        result
    }

    pub(super) async fn batch(
        &self,
        method: &'static str,
        sql: &'static str,
    ) -> Result<Vec<Result<usize, hiqlite::Error>>, StoreError> {
        validate_sql(sql)?;
        let floors = self.write_floors(WrittenTables::of(sql));
        #[cfg(feature = "cluster-read-cost-validation")]
        self.operations.write_calls.fetch_add(1, Ordering::Relaxed);
        let result = time_store_operation(
            &STORE_OPERATION_METRICS,
            StoreOperationClass::Write,
            method,
            timeout_store(self.inner().batch(sql)),
            |results| results.iter().all(Result::is_ok),
        )
        .await;
        drop(floors);
        result
    }

    pub(super) async fn is_healthy_db(&self) -> Result<(), StoreError> {
        timeout_store(self.inner().is_healthy_db()).await
    }
}

#[cfg(test)]
pub(super) fn disconnected_test_client() -> TimedClient {
    TimedClient {
        inner: TimedClientInner::Disconnected,
        facts: super::applied_view::SettingsWriteFloor::detached(),
        #[cfg(feature = "cluster-read-cost-validation")]
        operations: Arc::new(OperationCounters::default()),
    }
}

impl HiqliteAuthStore {
    pub(super) async fn local_bounded_reads_enabled(
        &self,
        default: bool,
    ) -> Result<bool, StoreError> {
        let rows = self
            .client()
            .query_map::<SettingValueRow, _>(
                "local_bounded_reads_enabled",
                "SELECT value FROM settings WHERE key = $1",
                params!(super::keys::BOUNDED_REPLICA_READS),
            )
            .await?;
        Ok(super::stored_switch(
            rows.first().map(|row| row.value.as_str()),
            default,
        ))
    }

    /// This store's settings floor, for another writer of `settings` that
    /// does not go through this store (the membership manager's client).
    #[must_use]
    pub fn settings_write_floor(&self) -> super::applied_view::SettingsWriteFloor {
        self.client().settings_write_floor()
    }

    /// [`SettingsStore::settings_snapshot`] from this node's replica: the
    /// applied view's settings memo reload (§4.3), under its proof rule only.
    pub(super) async fn local_settings_snapshot(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        let rows = self
            .client()
            .query_map::<SettingEntryRow, _>(
                "local_settings_snapshot",
                "SELECT key, value FROM settings ORDER BY key",
                params!(),
            )
            .await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    /// [`SettingsStore::get_settings`] from this node's replica, for
    /// [`super::CatalogueReader::display_settings`]'s bounded path only.
    pub(super) async fn local_get_settings(
        &self,
        keys: &[&str],
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        let keys = super::selected_settings_json(keys)?;
        let rows = self
            .client()
            .query_map::<SettingEntryRow, _>("local_get_settings", 
                "SELECT key, value FROM settings WHERE key IN (SELECT value FROM json_each($1)) ORDER BY key",
                params!(keys),
            )
            .await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    pub(super) fn client(&self) -> &TimedClient {
        &self.client
    }

    /// Carry a transaction-local proof around credential mutations. Replicated
    /// triggers start enforcing this after a guarded full-roster activation,
    /// so a rolled-back binary cannot race another node's readiness refresh
    /// and mutate authority with legacy SQL.
    pub(super) async fn credential_mutation(
        &self,
        method: &'static str,
        statements: Vec<(impl Into<Cow<'static, str>>, Params)>,
    ) -> Result<Vec<usize>, StoreError> {
        let statements = statements
            .into_iter()
            .map(|(sql, params)| (sql.into(), params))
            .collect::<Vec<(Cow<'static, str>, Params)>>();
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let statement_count = statements.len();
        let mut transaction = Vec::with_capacity(statement_count + 2);
        transaction.push((CREDENTIAL_MUTATION_INTENT_BEGIN_SQL.into(), params!()));
        transaction.extend(statements);
        transaction.push((CREDENTIAL_MUTATION_INTENT_END_SQL.into(), params!()));
        let results = self
            .client()
            .txn(method, transaction)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        if results.len() != statement_count + 2 {
            return Err(StoreError::Database(
                "credential mutation transaction returned the wrong result count".into(),
            ));
        }
        Ok(results[1..=statement_count].to_vec())
    }

    /// Delete one account in the transaction that also ends its access. See
    /// `adaptive_resource_attempts::owner_retirement` for what an account with
    /// adaptive playback history needs. `delete` binds the user ID as `$1`.
    async fn delete_user_row(
        &self,
        method: &'static str,
        id: i64,
        delete: &'static str,
        params: Params,
    ) -> Result<bool, StoreError> {
        use super::adaptive_resource_attempts::owner_retirement as retirement;
        use super::adaptive_resource_attempts::schema::OutageFence::Replicated;

        let ledger = self.adaptive_ledger(method).await?;
        let has_history = ledger == retirement::RECOGNIZED
            && one_count(
                self.client()
                    // authority: only an account with retained history detaches the fences.
                    .query_consistent_map::<CountRow, _>(
                        method,
                        retirement::HAS_HISTORY,
                        params!(id),
                    )
                    .await?,
            )? == 1;
        let plan = retirement::plan(Replicated, ledger, has_history, delete);
        let position = plan.before.len();
        let statements = plan
            .before
            .into_iter()
            .map(|sql| (sql, params!()))
            .chain([(plan.delete, params)])
            .chain(plan.after.into_iter().map(|sql| (sql, params!())))
            .collect();
        Ok(self.credential_mutation(method, statements).await?[position] > 0)
    }

    /// See `adaptive_resource_attempts::owner_retirement::ledger_sql`.
    async fn adaptive_ledger(&self, method: &'static str) -> Result<i64, StoreError> {
        use super::adaptive_resource_attempts::owner_retirement as retirement;
        use super::adaptive_resource_attempts::schema::OutageFence::Replicated;

        one_count(
            self.client()
                // authority: the committed ledger shape selects the delete transaction.
                .query_consistent_map::<CountRow, _>(
                    method,
                    retirement::ledger_sql(Replicated),
                    params!(),
                )
                .await?,
        )
    }

    /// Reset attempted client-call accounting before a validation workload.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_reset_operation_counts(&self) {
        self.client.operations.reset();
    }

    /// Snapshot attempted client-call accounting after a validation workload.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_operation_counts(&self) -> HiqliteOperationCounts {
        self.client.operations.snapshot()
    }

    /// Fail exactly the next local-query client call before network IO. This
    /// validation-only hook proves the catalogue boundary retries Authority
    /// rather than exposing a new application-visible error.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_fail_next_non_consistent_query(&self) {
        self.client
            .operations
            .fail_next_non_consistent_query
            .store(true, Ordering::Relaxed);
    }

    /// Let exactly one idempotent write commit, then replace its successful
    /// response with the production timeout error. The retry must discover
    /// the already-committed state rather than submit a different mutation.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_timeout_next_idempotent_write_after_commit(&self) {
        assert!(
            !self
                .client
                .operations
                .fail_next_idempotent_write_after_commit
                .swap(true, Ordering::Relaxed),
            "an idempotent after-commit timeout is already armed"
        );
    }

    /// Snapshot successful calls from the production metrics recorder. The
    /// validation contract compares deltas while it exclusively owns its
    /// three-voter fixture; production exposition remains process-wide.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_successful_metric_counts(&self) -> HiqliteOperationCounts {
        HiqliteOperationCounts {
            consistent_query_calls: STORE_OPERATION_METRICS
                .cell(
                    StoreOperationClass::AuthorityRead,
                    StoreOperationOutcome::Ok,
                )
                .count
                .load(Ordering::Relaxed),
            non_consistent_query_calls: STORE_OPERATION_METRICS
                .cell(StoreOperationClass::LocalRead, StoreOperationOutcome::Ok)
                .count
                .load(Ordering::Relaxed),
            write_calls: STORE_OPERATION_METRICS
                .cell(StoreOperationClass::Write, StoreOperationOutcome::Ok)
                .count
                .load(Ordering::Relaxed),
        }
    }

    /// Current production-metric count for statement-level write failures.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub fn validation_failed_write_metric_count(&self) -> u64 {
        STORE_OPERATION_METRICS
            .cell(StoreOperationClass::Write, StoreOperationOutcome::Error)
            .count
            .load(Ordering::Relaxed)
    }

    /// Submit a valid transaction whose statement violates the seeded
    /// instance-id uniqueness constraint. Hiqlite returns this as an inner
    /// statement error, which the production timer must classify as failed.
    #[cfg(feature = "cluster-read-cost-validation")]
    #[doc(hidden)]
    pub async fn validation_duplicate_instance_id_transaction(&self) -> Result<(), StoreError> {
        let results = self
            .client()
            .txn(
                "validation_duplicate_instance_id_transaction",
                [(
                    "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3)",
                    params!(keys::INSTANCE_ID, "duplicate", self.now()?),
                )],
            )
            .await?;
        results
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(())
    }

    /// Create the complete durable schema on a fresh cluster and seed its
    /// logical identity.
    ///
    /// Only the bootstrap coordinator calls this. Other voters call [`open`]
    /// after the acknowledged schema write has replicated.
    pub async fn bootstrap(
        client: Client,
        instance_id: &str,
        telemetry_path: &Path,
    ) -> Result<Self, StoreError> {
        Self::bootstrap_with_clock(client, instance_id, telemetry_path, Arc::new(SystemClock)).await
    }

    /// Bootstrap with a fixed clock for deterministic separate-process
    /// replicated-store validation. Production callers use [`Self::bootstrap`].
    #[doc(hidden)]
    pub async fn validation_bootstrap_at(
        client: Client,
        instance_id: &str,
        telemetry_path: &Path,
        now: i64,
    ) -> Result<Self, StoreError> {
        Self::bootstrap_with_clock(
            client,
            instance_id,
            telemetry_path,
            Arc::new(FixedClock(now)),
        )
        .await
    }

    async fn bootstrap_with_clock(
        client: Client,
        instance_id: &str,
        telemetry_path: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, StoreError> {
        validate_sql(AUTH_SCHEMA)?;
        let results = timeout_store(client.batch(AUTH_SCHEMA)).await?;
        for result in results {
            result.map_err(database_error)?;
        }
        // Bootstrap stamps `AUTH_SCHEMA_BASELINE_VERSION` below without running the
        // migration chain, so these installs are a second copy of every
        // `MigrateFrom` step in `migrate_schema`. A step added there must be
        // installed here too: the store contract
        // `fresh_bootstrap_matches_the_migration_chain_from_a_frozen_v42_tree`
        // compares the two object for object and fails when they drift.
        for result in timeout_store(client.batch(super::PLAYBACK_INPUT_SCHEMA)).await? {
            result.map_err(database_error)?;
        }
        super::hiqlite_catalog::install_schema(&client).await?;
        for result in
            timeout_store(client.batch(super::jellyfin_identity::JELLYFIN_IDENTITY_SCHEMA)).await?
        {
            result.map_err(database_error)?;
        }

        for result in
            timeout_store(client.batch(super::jellyfin_login::JELLYFIN_LOGIN_SCHEMA)).await?
        {
            result.map_err(database_error)?;
        }
        for result in timeout_store(client.batch(super::jellyfin_play::SCHEMA)).await? {
            result.map_err(database_error)?;
        }
        let columns = timeout_store(
            client
                // authority: restartable watch migration must inspect committed columns before its atomic schema transaction.
                .query_consistent_map::<super::jellyfin_watch::ColumnRow, _>(
                    "SELECT name FROM pragma_table_info('watch_state')",
                    params!(),
                ),
        )
        .await?;
        for result in
            timeout_store(client.txn(super::jellyfin_watch::migration_statements(&columns))).await?
        {
            result.map_err(database_error)?;
        }
        super::hiqlite_durable::install_schema(&client).await?;
        super::hiqlite_dv_conversion::install_schema(&client).await?;
        super::hiqlite_pretranscode::install_schema(&client).await?;
        super::hiqlite_sessions::install_schema(&client).await?;
        super::hiqlite_shared_cache::install_schema(&client).await?;
        super::hiqlite_timeline_annotations::install_schema(&client).await?;
        super::hiqlite_fragment_index_cluster::install_schema(&client).await?;
        super::hiqlite_background_jobs::install_schema(&client).await?;
        super::hiqlite_library_channels::install_schema(&client).await?;
        super::hiqlite_dvr::install_schema(&client).await?;
        // Fresh bootstrap stamps the current marker without traversing the
        // migration chain. Install its candidate memory table before that
        // marker, just as the corresponding migration does.
        client
            .txn([(super::candidate_recovery::SCHEMA, params!())])
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        client
            .txn(super::hiqlite_live_tv_resource::schema_statements())
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        client
            .txn(super::hiqlite_classification::migration_statements()?)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        client
            .txn(super::hiqlite_library_channels::subject_migration_statements()?)
            .await
            .map_err(database_error)?;

        Self::install_baseline_sharing_schema(&client).await?;
        super::sharing_source_schema::provision_dispatch_guard(
            &super::CountedClient::outside_membership(client.clone()),
        )
        .await?;
        let store = Self::with_clock(client, clock, NodeLocalTelemetry::open(telemetry_path)?);
        let now = store.now()?;
        // A fresh cluster starts on the oldest protocol this binary supports,
        // not the newest. Bootstrapping is not consent to activate protocol 5:
        // a brand new cluster must stay joinable by the previous release until
        // an operator explicitly narrows the active range.
        store
            .execute(
                "bootstrap_with_clock",
                "INSERT INTO cluster_meta \
                 (singleton, schema_version, protocol_min, protocol_max, migrated_at) \
                 VALUES (1, $1, $2, $2, $3) \
                 ON CONFLICT(singleton) DO NOTHING",
                params!(AUTH_SCHEMA_BASELINE_VERSION, AUTH_PROTOCOL_MIN, now),
            )
            .await?;
        store
            .verify_compatibility(ClusterCompatibility::CURRENT)
            .await?;
        let now = store.now()?;
        store
            .execute(
                "bootstrap_with_clock",
                "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
                 ON CONFLICT(key) DO NOTHING",
                params!(keys::INSTANCE_ID, instance_id, now),
            )
            .await?;
        let persisted = store.instance_id().await?;
        if persisted != instance_id {
            return Err(StoreError::Identity(format!(
                "cluster instance.id is {persisted}, refusing bootstrap as {instance_id}"
            )));
        }
        store.install_current_schema(None, true).await?;
        Ok(store)
    }

    async fn install_baseline_sharing_schema(client: &Client) -> Result<(), StoreError> {
        let mut objects = Vec::new();
        for schema in [
            super::sharing::SCHEMA,
            super::sharing_ingress_custody::SCHEMA,
        ] {
            for part in baseline_sharing_statements(schema) {
                let mut sql = part.trim();
                while sql.starts_with("--") {
                    sql = sql.split_once('\n').map_or("", |(_, rest)| rest.trim());
                }
                if sql.is_empty() {
                    continue;
                }
                let words: Vec<_> = sql.split_whitespace().collect();
                if words.len() < 3 || words[0] != "CREATE" || !matches!(words[1], "TABLE" | "INDEX")
                {
                    return Err(StoreError::Migration(
                        "unsupported baseline sharing schema statement".into(),
                    ));
                }
                objects.push((words[2], sql));
            }
        }
        let names = objects
            .iter()
            .map(|(name, _)| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        // authority: committed sharing object shape fences bootstrap DDL.
        let installed = timeout_store(client.query_consistent_map::<RemoteShapeRow, _>(
            format!(
                "SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names})"
            ),
            params!(),
        ))
        .await?;
        let mut pending = Vec::new();
        for (name, sql) in objects {
            let existing = installed
                .iter()
                .filter(|row| row.name == name)
                .collect::<Vec<_>>();
            match existing.as_slice() {
                [] => pending.push((sql.to_owned(), params!())),
                [row] if row.sql == sql => {}
                _ => {
                    return Err(StoreError::Migration(format!(
                        "incompatible sharing bootstrap object {name}"
                    )))
                }
            }
        }
        if !pending.is_empty() {
            for result in timeout_store(client.txn(pending)).await? {
                result.map_err(database_error)?;
            }
        }
        Ok(())
    }

    /// Open an already-bootstrapped cluster, refusing incompatible state.
    pub async fn open(client: Client, telemetry_path: &Path) -> Result<Self, StoreError> {
        super::sharing_source_schema::provision_dispatch_guard(
            &super::CountedClient::outside_membership(client.clone()),
        )
        .await?;
        let store = Self::with_clock(
            client,
            Arc::new(SystemClock),
            NodeLocalTelemetry::open(telemetry_path)?,
        );
        store
            .verify_compatibility(ClusterCompatibility::CURRENT)
            .await?;
        store.require_background_job_dispatch().await?;
        // Every file read projects the authored-HDR10+ fact, so a learner
        // waits for a voter to commit its extension rather than failing reads.
        if store.hdr10plus_authored_shape().await? != Some(true) {
            return Err(StoreError::Migration(
                "authored HDR10+ extension has not been committed by a voter".into(),
            ));
        }
        // Every background claim reads the reader turns.
        if !store.has_reader_turn_schema().await? {
            return Err(StoreError::Migration(
                "reader turns have not been committed by a voter".into(),
            ));
        }
        Ok(store)
    }

    /// Open the daemon's already-activated cluster, applying every supported
    /// additive schema step through the replicated state machine first.
    ///
    /// This path is intentionally separate from [`open`]: maintenance clients
    /// attach to a running voter and must never become a second migration
    /// coordinator. Every version step is one Raft transaction: a crash leaves
    /// either the prior version or a complete next version, and the next boot
    /// resumes the chain from the durable marker.
    pub async fn open_or_migrate(
        client: Client,
        telemetry_path: &Path,
    ) -> Result<Self, StoreError> {
        Self::open_or_migrate_with_admission(client, telemetry_path, None).await
    }

    pub(crate) async fn open_or_migrate_admitted(
        client: Client,
        telemetry_path: &Path,
        admission: &(dyn Fn() -> Result<(), StoreError> + Send + Sync),
    ) -> Result<Self, StoreError> {
        Self::open_or_migrate_with_admission(client, telemetry_path, Some(admission)).await
    }

    async fn open_or_migrate_with_admission(
        client: Client,
        telemetry_path: &Path,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<Self, StoreError> {
        super::sharing_source_schema::provision_dispatch_guard(
            &super::CountedClient::outside_membership(client.clone()),
        )
        .await?;
        let store = Self::with_clock(
            client,
            Arc::new(SystemClock),
            NodeLocalTelemetry::open(telemetry_path)?,
        );
        store.migrate_schema(admission).await?;
        store
            .verify_compatibility(ClusterCompatibility::CURRENT)
            .await?;
        Ok(store)
    }

    async fn analysis_component_schema_is_current(&self) -> Result<bool, StoreError> {
        let sql = super::hiqlite_fragment_index_cluster::ANALYSIS_COMPONENT_SCHEMA_CURRENT_SQL;
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<CountRow, _>(
                "analysis_component_schema_is_current",
                sql,
                params!(),
            )
            .await?;
        Ok(rows.len() == 1
            && rows[0].count
                == super::hiqlite_fragment_index_cluster::ANALYSIS_COMPONENT_SCHEMA_OBJECTS)
    }

    // A private sharing effort used70..73 before main assigned those
    // ordinals to different families. Never let either lineage bridge or
    // ordinary dispatch reinterpret its Source/custody objects as main DDL.
    async fn refuse_ambiguous_sharing_lineage(&self) -> Result<(), StoreError> {
        let version = self.committed_schema_version_unchecked().await?;
        if version < SHARING_SCHEMA_VERSION {
            // authority: shape recognition must precede any migration write.
            let rows = self.client().query_consistent_map::<CountRow,_>("refuse_ambiguous_sharing_lineage", 
                "SELECT COUNT(*) AS count FROM sqlite_master WHERE type='table' AND name IN ('sharing_identity','sharing_source_schema_installation','sharing_source_session_bindings','sharing_ingress_custody')",params!()).await?;
            if sharing_lineage_is_ambiguous(version, rows.first().map_or(0, |row| row.count)) {
                return Err(StoreError::Migration(
                    "private sharing lineage collides with published main schema; coordinated migration requires explicit lineage qualification".into()));
            }
        }
        Ok(())
    }

    /// Every admission-checked `install_*` step that both a fresh bootstrap
    /// and an open at the current marker run, in installation order. Each is
    /// idempotent.
    ///
    /// They are awaited through this table (`install_current_schema`) and not
    /// one by one: an unoptimized build gives every `.await` in a function
    /// its own stack slots for the awaited future, two copies of it, so fifty
    /// installers of about 5 KB each added half a megabyte to the poll frame
    /// of each of the two functions that listed them.
    const CURRENT_SCHEMA_INSTALLERS: &'static [SchemaInstaller] = &[
        |store, admission, _| Box::pin(store.install_remote_schema(admission)),
        |store, admission, _| Box::pin(store.install_invitation_schema(admission)),
        |store, admission, _| Box::pin(store.install_source_arbitration_schema(admission)),
        |store, admission, _| Box::pin(store.install_analysis_coordination_schema(admission)),
        |store, admission, _| Box::pin(store.install_playback_input_keys_schema(admission)),
        |store, admission, _| Box::pin(store.install_playback_device_caps_schema(admission)),
        |store, admission, _| Box::pin(store.install_hdr10plus_generated_schema(admission)),
        |store, admission, _| Box::pin(store.install_hdr10plus_authored_schema(admission)),
        |store, admission, _| Box::pin(store.install_title_logos_schema(admission)),
        |store, admission, _| Box::pin(store.install_fragment_index_fresh_schema(admission)),
        |store, admission, _| Box::pin(store.install_subtitle_managed_schema(admission)),
        |store, admission, _| Box::pin(store.install_subtitle_translation_schema(admission)),
        |store, admission, _| Box::pin(store.install_subtitle_text_translation_schema(admission)),
        |store, admission, _| Box::pin(store.install_offline_stored_subtitle_column(admission)),
        |store, admission, _| Box::pin(store.install_shared_caption_schema(admission)),
        |store, admission, _| Box::pin(store.install_library_annotations_schema(admission)),
        |store, admission, _| Box::pin(store.install_resource_settings_schema(admission)),
        |store, admission, _| Box::pin(store.install_adaptive_attempt_schema(admission)),
        |store, admission, _| Box::pin(store.install_library_curation_schema(admission)),
        |store, admission, _| Box::pin(store.install_dv_title_jobs_schema(admission)),
        |store, admission, _| Box::pin(store.install_enhancement_admin_priority_schema(admission)),
        |store, admission, _| Box::pin(store.install_playback_handoffs_schema(admission)),
        |store, admission, _| Box::pin(store.install_device_sign_ins_schema(admission)),
        |store, admission, _| Box::pin(store.install_device_sign_in_nearby_schema(admission)),
        |store, admission, _| Box::pin(store.install_access_tokens_schema(admission)),
        |store, admission, _| Box::pin(store.install_delegation_schema(admission)),
        |store, admission, _| Box::pin(store.install_dispatch_turns(admission)),
        |store, admission, _| Box::pin(store.install_scan_request_v2_schema(admission)),
        // After every table it reads for accounts deleted before it.
        |store, admission, _| Box::pin(store.install_user_identity_schema(admission)),
        |store, admission, _| Box::pin(store.install_custody_retention_schema(admission)),
        |store, admission, _| Box::pin(store.install_fragment_publication_schema(admission)),
        |store, admission, _| Box::pin(store.install_offloaded_schema(admission)),
        |store, admission, _| Box::pin(store.install_storage_domain_pending_schema(admission)),
        |store, admission, _| Box::pin(store.install_adaptive_source_scope(admission)),
        |store, admission, _| Box::pin(store.install_adaptive_trial_domain(admission)),
        |store, admission, _| Box::pin(store.install_dvr_capture_custody(admission)),
        |store, admission, _| Box::pin(store.install_encoded_output_publications(admission)),
        |store, admission, _| Box::pin(store.install_dv_refit_schema(admission)),
        |store, admission, _| Box::pin(store.install_analysis_source_scope_schema(admission)),
        |store, admission, _| Box::pin(store.install_dv_m7_attempt_schema(admission)),
        |store, admission, _| Box::pin(store.install_dv_m7_outcome_schema(admission)),
        |store, admission, _| Box::pin(store.install_dv_m7_supersession_schema(admission)),
        |store, admission, _| Box::pin(store.install_apply_indexes_schema(admission)),
        |store, admission, _| {
            Box::pin(store.install_analysis_history_sweep_schema(
                admission,
                super::analysis_history_sweep::BEFORE_DISPATCH,
            ))
        },
        |store, admission, _| Box::pin(store.install_later_run_indexes(admission)),
        // The lease expand replaces the resource views the managed v7 step
        // and the analysis source scope installed above it.
        |store, admission, fresh| Box::pin(store.install_source_leases_schema(admission, fresh)),
        |store, admission, _| Box::pin(store.install_background_job_dispatch(admission)),
        // Dispatch recreates the version 2 sweep trigger, so version 3 follows.
        |store, admission, _| {
            Box::pin(store.install_analysis_history_sweep_schema(
                admission,
                super::analysis_history_sweep::VERSION,
            ))
        },
        |store, admission, _| Box::pin(store.install_dvr_recording_airing_index(admission)),
        |store, admission, _| Box::pin(store.install_subtitle_translation_indexes(admission)),
        |store, admission, _| Box::pin(store.install_waiter_consumer_index(admission)),
        |store, admission, _| Box::pin(store.install_dv_active_area_schema(admission)),
        |store, admission, _| Box::pin(store.install_dv_lost_conversions_schema(admission)),
        |store, admission, _| Box::pin(store.install_maintenance_indexes(admission)),
        |store, admission, _| Box::pin(store.install_queue_upkeep(admission)),
        // Binge first: the version-2 watch-signal triggers read its tables.
        |store, admission, _| Box::pin(store.install_binge_schema(admission)),
        |store, admission, _| Box::pin(store.install_watch_signal_schema(admission)),
        |store, admission, _| Box::pin(store.install_subtitle_engine_receipts_schema(admission)),
        |store, admission, _| Box::pin(store.install_reader_turn_schema(admission)),
        // After dispatch, whose publication trigger marks the requests ready.
        |store, admission, _| Box::pin(store.install_analysis_ready_interest(admission)),
        |store, admission, _| Box::pin(store.install_sharing_limits(admission)),
    ];

    /// `fresh` is true only while bootstrapping a new cluster.
    async fn install_current_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
        fresh: bool,
    ) -> Result<(), StoreError> {
        for install in Self::CURRENT_SCHEMA_INSTALLERS {
            install(self, admission, fresh).await?;
        }
        Ok(())
    }

    // Migration branches use distinct transaction array types. Keeping their
    // concrete async temporaries in one poll frame overflowed a normal 2 MiB
    // startup thread. Collect before constructing one erased Vec transaction;
    // SQL order, validation, deadlines and commit-unknown settlement stay in
    // the existing TimedClient and settle_migration_attempt paths.
    fn schema_migration_transaction<C, Q>(&self, statements: Q) -> SchemaMigrationTransaction<'_>
    where
        Q: IntoIterator<Item = (C, hiqlite::Params)>,
        C: Into<Cow<'static, str>>,
    {
        let statements: Vec<(Cow<'static, str>, hiqlite::Params)> = statements
            .into_iter()
            .map(|(sql, params)| (sql.into(), params))
            .collect();
        Box::pin(
            self.client()
                .txn("schema_migration_transaction", statements),
        )
    }

    async fn migrate_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        self.refuse_ambiguous_sharing_lineage().await?;
        self.bridge_private_lineage(admission).await?;
        loop {
            let sql = "SELECT schema_version, protocol_min, protocol_max \
                       FROM cluster_meta WHERE singleton = 1";
            let rows = self
                .client()
                .query_consistent_map::<CompatibilityRow, _>("migrate_schema", sql, params!())
                .await?;
            admit_schema_migration(admission)?;
            match schema_migration_action(&rows, ClusterCompatibility::CURRENT)? {
                SchemaMigrationAction::Current => {
                    return self.install_current_schema(admission, false).await;
                }
                SchemaMigrationAction::MigrateFrom(AUTH_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_catalog::READING_STATE_TABLE_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_catalog::READING_STATE_INDEX_SCHEMA,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(READING_SCHEMA_VERSION, now, AUTH_SCHEMA_MIGRATION_SOURCE),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(AUTH_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(BOOK_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::hiqlite_catalog::BOOK_AUTHOR_SCHEMA, params!()),
                            (super::hiqlite_catalog::BOOK_WORK_SCHEMA, params!()),
                            (super::hiqlite_catalog::BOOK_EDITION_SCHEMA, params!()),
                            (super::hiqlite_catalog::BOOK_SOURCE_SCHEMA, params!()),
                            (super::hiqlite_catalog::BOOK_WORK_INDEX_SCHEMA, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    LEASE_SCHEMA_MIGRATION_SOURCE,
                                    now,
                                    BOOK_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(BOOK_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(LEASE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::hiqlite_coordination::JOB_LEASES_SCHEMA, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    PRETRANSCODE_SCHEMA_MIGRATION_SOURCE,
                                    now,
                                    LEASE_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(LEASE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(PRETRANSCODE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_pretranscode::CACHE_MANIFEST_DIGEST_MIGRATION,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::CACHE_SCRUB_CURSOR_MIGRATION,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_JOBS_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_DUE_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_DEDUPE_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_STAGING_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_ACTIVE_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_pretranscode::PRETRANSCODE_SOURCE_TRIGGER,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE,
                                    now,
                                    PRETRANSCODE_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(PRETRANSCODE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_REQUESTS_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_REQUESTS_EXPIRY_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_PLAYBACK_POINTERS_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSIONS_V10_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSIONS_OWNER_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSIONS_USER_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSIONS_EXPIRY_INDEX,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSIONS_RETENTION_INDEX,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    SHARED_CACHE_SCHEMA_MIGRATION_SOURCE,
                                    now,
                                    MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(SHARED_CACHE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_shared_cache::migration_statements();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE,
                            now,
                            SHARED_CACHE_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(SHARED_CACHE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_fragment_index_cluster::
                        fragment_index_schema_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            FRAGMENT_INDEX_SCHEMA_VERSION,
                            now,
                            FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(ANALYSIS_REQUEST_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_fragment_index_cluster::
                        analysis_request_schema_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ANALYSIS_REQUEST_SCHEMA_VERSION,
                            now,
                            ANALYSIS_REQUEST_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        ANALYSIS_REQUEST_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(TERMINAL_ACK_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_TERMINAL_ACKS_SCHEMA,
                                params!(),
                            ),
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_TERMINAL_ACKS_EXPIRY_INDEX,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    TERMINAL_ACK_SCHEMA_VERSION,
                                    now,
                                    TERMINAL_ACK_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(TERMINAL_ACK_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    ANALYSIS_HISTORY_INDEX_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_fragment_index_cluster::
                        analysis_history_index_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ANALYSIS_HISTORY_INDEX_SCHEMA_VERSION,
                            now,
                            ANALYSIS_HISTORY_INDEX_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        ANALYSIS_HISTORY_INDEX_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(TERMINAL_REASON_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_TERMINAL_REASON_MIGRATION,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    TERMINAL_REASON_SCHEMA_VERSION,
                                    now,
                                    TERMINAL_REASON_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(TERMINAL_REASON_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(PUBLICATION_FENCE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_sessions::MEDIA_SESSION_PUBLICATION_FENCE_MIGRATION,
                                params!(),
                            ),
                            (
                                super::MEDIA_SESSION_PUBLICATION_CLAIM_TRIGGER_SCHEMA,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    PUBLICATION_FENCE_SCHEMA_VERSION,
                                    now,
                                    PUBLICATION_FENCE_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        PUBLICATION_FENCE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(PUBLICATION_CLAIM_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::MEDIA_SESSION_PUBLICATION_CLAIM_TRIGGER_SCHEMA,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    PUBLICATION_CLAIM_SCHEMA_VERSION,
                                    now,
                                    PUBLICATION_CLAIM_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        PUBLICATION_CLAIM_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    DOLBY_VISION_COLUMNS_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    // One entry per statement: the replicated transport runs
                    // each through rusqlite's `execute`, which refuses a
                    // multi-statement string outright.
                    let mut statements: Vec<(&str, hiqlite::Params)> =
                        super::FILES_DOLBY_VISION_COLUMNS
                            .iter()
                            .map(|statement| (*statement, params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3",
                        params!(
                            DOLBY_VISION_COLUMNS_SCHEMA_VERSION,
                            now,
                            DOLBY_VISION_COLUMNS_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        DOLBY_VISION_COLUMNS_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    TIMELINE_ANNOTATIONS_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::hiqlite_timeline_annotations::SCHEMA, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    TIMELINE_ANNOTATIONS_SCHEMA_VERSION,
                                    now,
                                    TIMELINE_ANNOTATIONS_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        TIMELINE_ANNOTATIONS_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    TIMELINE_MANUAL_OVERRIDES_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::hiqlite_timeline_annotations::MANUAL_SCHEMA,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    TIMELINE_MANUAL_OVERRIDES_SCHEMA_VERSION,
                                    now,
                                    TIMELINE_MANUAL_OVERRIDES_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        TIMELINE_MANUAL_OVERRIDES_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(ANALYSIS_COMPONENT_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = if self.analysis_component_schema_is_current().await? {
                        Vec::new()
                    } else {
                        super::hiqlite_fragment_index_cluster::
                            analysis_component_migration_statements()?
                    };
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ANALYSIS_COMPONENT_SCHEMA_VERSION,
                            now,
                            ANALYSIS_COMPONENT_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        ANALYSIS_COMPONENT_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(STAGED_GENERATION_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::MEDIA_SESSION_PREPARATIONS_SCHEMA, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    STAGED_GENERATION_SCHEMA_VERSION,
                                    now,
                                    STAGED_GENERATION_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        STAGED_GENERATION_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(DV_CONVERSIONS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::dv_conversion::DV_CONVERSIONS_MIGRATION_SCHEMA,
                                params!(),
                            ),
                            (
                                super::dv_conversion::DV_CONVERSIONS_MIGRATION_QUEUE_INDEX,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    DV_CONVERSIONS_SCHEMA_VERSION,
                                    now,
                                    DV_CONVERSIONS_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(DV_CONVERSIONS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(DV_RECOVERY_GUARDS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::dv_conversion::DV_RECOVERY_GUARDS_MIGRATION_COLUMN,
                                params!(),
                            ),
                            (
                                super::dv_conversion::DV_RECOVERY_GUARDS_MIGRATION_LINK_INDEX,
                                params!(),
                            ),
                            (
                                super::dv_conversion::DV_RECOVERY_GUARDS_MIGRATION_SCHEMA,
                                params!(),
                            ),
                            (
                                super::dv_conversion::DV_RECOVERY_GUARDS_MIGRATION_FILE_INDEX,
                                params!(),
                            ),
                            (
                                super::dv_conversion::DV_QUEUE_ADMISSION_MIGRATION_TRIGGER,
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    DV_RECOVERY_GUARDS_SCHEMA_VERSION,
                                    now,
                                    DV_RECOVERY_GUARDS_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        DV_RECOVERY_GUARDS_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(ATTEMPT_ERRORS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements =
                        super::hiqlite_fragment_index_cluster::analysis_attempt_errors_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ATTEMPT_ERRORS_SCHEMA_VERSION,
                            now,
                            ATTEMPT_ERRORS_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    // `ADD COLUMN` is not idempotent, and two voters can
                    // observe the same predecessor before either transaction
                    // commits. `settle_migration_attempt` is what turns the
                    // loser's duplicate-column failure into an observation
                    // that the step is already done.
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(ATTEMPT_ERRORS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(REQUEST_IDENTITY_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements =
                        super::hiqlite_fragment_index_cluster::analysis_request_identity_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            REQUEST_IDENTITY_SCHEMA_VERSION,
                            now,
                            REQUEST_IDENTITY_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    // `ADD COLUMN` is not idempotent, and two voters can
                    // observe the same predecessor before either transaction
                    // commits. `settle_migration_attempt` is what turns the
                    // loser's duplicate-column failure into an observation
                    // that the step is already done.
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        REQUEST_IDENTITY_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(DESIRED_SELECTION_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // A new table rather than a column, so this step *is*
                    // idempotent on its own — but it still settles through the
                    // same helper as every other, because the schema-version
                    // update is not: two voters observing the same predecessor
                    // both try to advance it and exactly one may win.
                    let statements = vec![
                        (super::MEDIA_PLAYBACK_DESIRED_SCHEMA.to_owned(), params!()),
                        (
                            "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                             WHERE singleton = 1 AND schema_version = $3"
                                .to_owned(),
                            params!(
                                DESIRED_SELECTION_SCHEMA_VERSION,
                                now,
                                DESIRED_SELECTION_SCHEMA_MIGRATION_SOURCE
                            ),
                        ),
                    ];
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        DESIRED_SELECTION_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    POINTER_DESIRED_FENCE_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    // A column plus two triggers, settled through the same
                    // helper as every other step. The three statements are one
                    // step on purpose: a column nothing enforces is not a
                    // fence, and a trigger cannot be created on a column that
                    // does not exist. `ALTER TABLE ... ADD COLUMN` is not
                    // idempotent, which is exactly why the schema-version CAS
                    // below has to be the thing that decides who applied it.
                    let mut statements = vec![
                        (
                            super::MEDIA_PLAYBACK_POINTER_DESIRED_REVISION_COLUMN.to_owned(),
                            params!(),
                        ),
                        (
                            super::MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_INSERT_TRIGGER.to_owned(),
                            params!(),
                        ),
                        (
                            super::MEDIA_PLAYBACK_POINTER_DESIRED_FENCE_UPDATE_TRIGGER.to_owned(),
                            params!(),
                        ),
                        (
                            "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                             WHERE singleton = 1 AND schema_version = $3"
                                .to_owned(),
                            params!(
                                POINTER_DESIRED_FENCE_SCHEMA_VERSION,
                                now,
                                POINTER_DESIRED_FENCE_SCHEMA_MIGRATION_SOURCE
                            ),
                        ),
                    ];
                    // The `ALTER` is dropped when the column is already there,
                    // and that is not belt-and-braces. A cluster bootstrapped
                    // from the current install schema has the column from its
                    // first moment, because the fresh table declares it — so a
                    // database whose marker still names an older version has
                    // the column but not the step, and replaying the chain
                    // across it meets `duplicate column name` rather than an
                    // upgrade. `settle_migration_attempt` cannot rescue that:
                    // it forgives a failure only when *another voter* has
                    // advanced the marker, and here nobody has. Asking the
                    // schema what it already holds is the shape the analysis
                    // component migration uses, for this exact reason.
                    if self.pointer_desired_revision_column_present().await? {
                        statements.remove(0);
                    }
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        POINTER_DESIRED_FENCE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_fragment_index_cluster::
                        analysis_terminal_identity_index_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_VERSION,
                            now,
                            ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(DRAIN_DEADLINE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // One nullable column and the trigger that keeps a binary
                    // from before it out of a draining row's ownership. Null
                    // is "not draining", so every row already in this table
                    // is correct the instant the column exists.
                    let mut statements = vec![
                        (
                            super::MEDIA_SESSION_DRAIN_DEADLINE_COLUMN.to_owned(),
                            params!(),
                        ),
                        (
                            super::MEDIA_SESSION_DRAIN_OWNERSHIP_FENCE_TRIGGER.to_owned(),
                            params!(),
                        ),
                        (
                            "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                             WHERE singleton = 1 AND schema_version = $3"
                                .to_owned(),
                            params!(
                                DRAIN_DEADLINE_SCHEMA_VERSION,
                                now,
                                DRAIN_DEADLINE_SCHEMA_MIGRATION_SOURCE
                            ),
                        ),
                    ];
                    if self.drain_deadline_column_present().await? {
                        statements.remove(0);
                    }
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(DRAIN_DEADLINE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(PRODUCER_RECOVERY_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // `CREATE TABLE IF NOT EXISTS` is idempotent, so unlike the
                    // `ADD COLUMN` steps this one is safe for both voters to
                    // attempt: the loser's transaction still commits, and its
                    // conditional `UPDATE` simply matches nothing because the
                    // winner already moved the marker. `settle_migration_attempt`
                    // is not what makes that safe — it inspects the marker only
                    // when the transaction *failed* — so the safety here is the
                    // statement's own idempotence, and it is worth saying so
                    // rather than borrowing a guarantee from the wrong place.
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::MEDIA_SESSION_PRODUCER_RECOVERY_SCHEMA, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    PRODUCER_RECOVERY_SCHEMA_VERSION,
                                    now,
                                    PRODUCER_RECOVERY_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        PRODUCER_RECOVERY_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(RECOVERY_EPOCH_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // `ADD COLUMN`, so the `REQUEST_IDENTITY` shape rather than
                    // the `PRODUCER_RECOVERY` one: not idempotent, two voters
                    // can observe the same predecessor, and
                    // `settle_migration_attempt` is what turns the loser's
                    // duplicate-column failure into an observation that the
                    // step is already done.
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (
                                super::MEDIA_SESSION_RECOVERY_EPOCH_SCHEMA.to_owned(),
                                params!(),
                            ),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3"
                                    .to_owned(),
                                params!(
                                    RECOVERY_EPOCH_SCHEMA_VERSION,
                                    now,
                                    RECOVERY_EPOCH_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(RECOVERY_EPOCH_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    OFFLINE_RECOVERY_CLAIM_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::OFFLINE_CLAIM_GENERATION_SCHEMA.to_owned(), params!()),
                            (super::OFFLINE_RECOVERY_STATE_SCHEMA.to_owned(), params!()),
                            (super::OFFLINE_ALTERNATE_RECIPE_SCHEMA.to_owned(), params!()),
                            (
                                super::CACHE_PUBLICATION_GENERATION_SCHEMA.to_owned(),
                                params!(),
                            ),
                            (
                                super::CACHE_PUBLICATION_GENERATION_GUARD_SCHEMA.to_owned(),
                                params!(),
                            ),
                            (
                                super::OFFLINE_CLAIM_LIFECYCLE_GUARD_SCHEMA.to_owned(),
                                params!(),
                            ),
                            (super::OFFLINE_RECOVERY_GUARD_SCHEMA.to_owned(), params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3"
                                    .to_owned(),
                                params!(
                                    OFFLINE_RECOVERY_CLAIM_SCHEMA_VERSION,
                                    now,
                                    OFFLINE_RECOVERY_CLAIM_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(
                        OFFLINE_RECOVERY_CLAIM_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(LIBRARY_CHANNELS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_library_channels::migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            LIBRARY_CHANNELS_SCHEMA_VERSION,
                            now,
                            LIBRARY_CHANNELS_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        LIBRARY_CHANNELS_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    let mut statements =
                        super::hiqlite_library_channels::build_state_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_VERSION,
                            now,
                            LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(DVR_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_dvr::migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(DVR_SCHEMA_VERSION, now, DVR_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(DVR_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(DVR_SCHEMA_VERSION) => {
                    let now = self.now()?;
                    let mut statements =
                        super::hiqlite_library_channels::subject_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(SUBJECT_SCHEMA_VERSION, now, DVR_SCHEMA_VERSION),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(DVR_SCHEMA_VERSION, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(DVR_EVENT_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_dvr::event_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            DVR_EVENT_SCHEMA_VERSION,
                            now,
                            DVR_EVENT_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(DVR_EVENT_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(VIDEO_CODEC_TAG_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::FILES_VIDEO_CODEC_TAG_COLUMN, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    VIDEO_CODEC_TAG_SCHEMA_VERSION,
                                    now,
                                    VIDEO_CODEC_TAG_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(VIDEO_CODEC_TAG_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(VIDEO_CODEC_TAG_SCHEMA_VERSION) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_classification::migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            CLASSIFICATION_SCHEMA_VERSION,
                            now,
                            VIDEO_CODEC_TAG_SCHEMA_VERSION
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(VIDEO_CODEC_TAG_SCHEMA_VERSION, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    CONTENT_ANALYSIS_REPAIR_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    let mut statements =
                        super::hiqlite_fragment_index_cluster::content_analysis_repair_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            CONTENT_ANALYSIS_REPAIR_SCHEMA_VERSION,
                            now,
                            CONTENT_ANALYSIS_REPAIR_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        CONTENT_ANALYSIS_REPAIR_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(FIELD_ORDER_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self
                        .schema_migration_transaction([
                            (super::FILES_FIELD_ORDER_COLUMN, params!()),
                            (
                                "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                                 WHERE singleton = 1 AND schema_version = $3",
                                params!(
                                    FIELD_ORDER_SCHEMA_VERSION,
                                    now,
                                    FIELD_ORDER_SCHEMA_MIGRATION_SOURCE
                                ),
                            ),
                        ])
                        .await;
                    self.settle_migration_attempt(FIELD_ORDER_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(LUMINANCE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::FILES_LUMINANCE_COLUMNS
                        .iter()
                        .map(|sql| ((*sql).to_owned(), params!()))
                        .collect::<Vec<_>>();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            LUMINANCE_SCHEMA_VERSION,
                            now,
                            LUMINANCE_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(LUMINANCE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    DOWNLOADED_SUBTITLES_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(vec![
                        (super::downloaded_subtitles::SCHEMA.to_owned(), params!()),
                        ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                            params!(DOWNLOADED_SUBTITLES_SCHEMA_VERSION, now, DOWNLOADED_SUBTITLES_SCHEMA_MIGRATION_SOURCE)),
                    ]).await;
                    self.settle_migration_attempt(
                        DOWNLOADED_SUBTITLES_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(FILE_GRANTS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_durable::file_grants_migration_statements();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            FILE_GRANTS_SCHEMA_VERSION,
                            now,
                            FILE_GRANTS_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(FILE_GRANTS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(SUBTITLE_SOURCE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_fragment_index_cluster::subtitle_source_schema_migration_statements()?;
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(SUBTITLE_SOURCE_SCHEMA_VERSION, now, SUBTITLE_SOURCE_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(SUBTITLE_SOURCE_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(ITEM_READ_INDEXES_SCHEMA_MIGRATION_SOURCE) => {
                    // Indexes only, all `IF NOT EXISTS`: one small Raft entry
                    // (the DDL text, never index pages) that every voter
                    // applies by building the indexes from its own `items`
                    // table. The build holds that voter's state-machine writer
                    // for its duration (measured in the K-05 evidence: tens of
                    // milliseconds for 75,600 items); reads keep their WAL
                    // snapshot throughout.
                    let now = self.now()?;
                    let mut statements = Vec::new();
                    for sql in super::sql_source::item_read_index_statements() {
                        validate_sql(sql)?;
                        statements.push((sql.to_owned(), params!()));
                    }
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
                         WHERE singleton = 1 AND schema_version = $3"
                            .to_owned(),
                        params!(
                            ITEM_READ_INDEXES_SCHEMA_VERSION,
                            now,
                            ITEM_READ_INDEXES_SCHEMA_MIGRATION_SOURCE
                        ),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        ITEM_READ_INDEXES_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(BACKGROUND_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(BACKGROUND_JOBS_SCHEMA_VERSION, now, BACKGROUND_JOBS_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(BACKGROUND_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(LIBRARY_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_domain::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(LIBRARY_JOBS_SCHEMA_VERSION, now, LIBRARY_JOBS_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(LIBRARY_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(LIBRARY_REQUESTS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_library::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(LIBRARY_REQUESTS_SCHEMA_VERSION, now, LIBRARY_REQUESTS_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        LIBRARY_REQUESTS_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(JOB_RESOURCES_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_resources::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(JOB_RESOURCES_SCHEMA_VERSION, now, JOB_RESOURCES_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(JOB_RESOURCES_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(PROVIDER_BUDGET_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_provider::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(PROVIDER_BUDGET_SCHEMA_VERSION, now, PROVIDER_BUDGET_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(PROVIDER_BUDGET_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(SUBTITLE_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_subtitle::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push((
                        super::background_jobs_subtitle::RESET_LEGACY.to_owned(),
                        params!(),
                    ));
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(SUBTITLE_JOBS_SCHEMA_VERSION, now, SUBTITLE_JOBS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(SUBTITLE_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(ARTWORK_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_artwork::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(ARTWORK_JOBS_SCHEMA_VERSION, now, ARTWORK_JOBS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(ARTWORK_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(TRANSCODE_COPIES_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_transcode::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(TRANSCODE_COPIES_SCHEMA_VERSION, now, TRANSCODE_COPIES_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        TRANSCODE_COPIES_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(PREDICTIONS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_predictions::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(PREDICTIONS_SCHEMA_VERSION, now, PREDICTIONS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(PREDICTIONS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(EMBEDDINGS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_embeddings::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(EMBEDDINGS_SCHEMA_VERSION, now, EMBEDDINGS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(EMBEDDINGS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(PROBE_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_probe::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(PROBE_JOBS_SCHEMA_VERSION, now, PROBE_JOBS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(PROBE_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(INTEGRITY_JOBS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_integrity::SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(INTEGRITY_JOBS_SCHEMA_VERSION, now, INTEGRITY_JOBS_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(INTEGRITY_JOBS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(LIVE_TV_RESOURCE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements = super::hiqlite_live_tv_resource::schema_statements();
                    statements.push((
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(LIVE_TV_RESOURCE_SCHEMA_VERSION,now,LIVE_TV_RESOURCE_SCHEMA_MIGRATION_SOURCE),
                    ));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        LIVE_TV_RESOURCE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(SUBTITLE_RECONCILE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs_subtitle::RECONCILE_SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(SUBTITLE_RECONCILE_SCHEMA_VERSION, now, SUBTITLE_RECONCILE_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        SUBTITLE_RECONCILE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(JOB_RETENTION_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs::RETENTION_SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(JOB_RETENTION_SCHEMA_VERSION, now, JOB_RETENTION_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(JOB_RETENTION_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(RECEIPT_PRESSURE_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> =
                        super::background_jobs::RECEIPT_PRESSURE_SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!()))
                            .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(RECEIPT_PRESSURE_SCHEMA_VERSION, now, RECEIPT_PRESSURE_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(
                        RECEIPT_PRESSURE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(VIEWER_ANALYSIS_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // Hiqlite rejects this mix of DDL and a source-reservation
                    // backfill in one transaction. Each statement is replay-safe
                    // (IF NOT EXISTS or ON CONFLICT DO NOTHING), so a crash
                    // before the marker advance resumes the same batch.
                    for result in self
                        .client()
                        .batch(
                            "migrate_schema",
                            super::background_jobs::VIEWER_ANALYSIS_SCHEMA,
                        )
                        .await?
                    {
                        result.map_err(database_error)?;
                    }
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(vec![("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(VIEWER_ANALYSIS_SCHEMA_VERSION, now, VIEWER_ANALYSIS_SCHEMA_MIGRATION_SOURCE))]).await;
                    self.settle_migration_attempt(VIEWER_ANALYSIS_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    ANALYSIS_RESULT_LOOKUP_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(vec![
                        (super::fragment_index_cluster::ANALYSIS_RESULT_TARGET_FORCE_SCHEMA.to_owned(), params!()),
                        ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                            params!(ANALYSIS_RESULT_LOOKUP_SCHEMA_VERSION, now, ANALYSIS_RESULT_LOOKUP_SCHEMA_MIGRATION_SOURCE)),
                    ]).await;
                    self.settle_migration_attempt(
                        ANALYSIS_RESULT_LOOKUP_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(PREPARATION_INDEX_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(vec![
                        (super::background_jobs::PREPARATION_INDEX_SCHEMA.to_owned(), params!()),
                        ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                            params!(PREPARATION_INDEX_SCHEMA_VERSION, now, PREPARATION_INDEX_SCHEMA_MIGRATION_SOURCE)),
                    ]).await;
                    self.settle_migration_attempt(
                        PREPARATION_INDEX_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(
                    DV_REQUEST_PROVENANCE_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(vec![
                        (super::dv_conversion::DV_REQUEST_PROVENANCE_COLUMN.to_owned(), params!()),
                        ("DROP TRIGGER dv_queue_admission_settings_ai".to_owned(), params!()),
                        (super::dv_conversion::DV_REQUEST_PROVENANCE_TRIGGER.to_owned(), params!()),
                        ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                            params!(DV_REQUEST_PROVENANCE_SCHEMA_VERSION, now, DV_REQUEST_PROVENANCE_SCHEMA_MIGRATION_SOURCE)),
                    ]).await;
                    self.settle_migration_attempt(
                        DV_REQUEST_PROVENANCE_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(PLAYBACK_INPUT_SCHEMA_MIGRATION_SOURCE) => {
                    Box::pin(self.migrate_playback_inputs(admission)).await?;
                }
                SchemaMigrationAction::MigrateFrom(OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    // Like the desired-selection/drain migrations, tolerate
                    // an already-present additive column during upgrade replay.
                    // An incompatible type/nullability is not an audio snapshot.
                    // authority: a stale replica could miss a committed audio_recipe column and replay its ADD COLUMN.
                    let columns = self.client().query_consistent_map::<CountRow, _>("migrate_schema", 
                        "SELECT COUNT(*) AS count FROM pragma_table_info('offline_packages') WHERE name = 'audio_recipe' AND upper(type) = 'TEXT' AND \"notnull\" = 0", params!()).await?;
                    let mut statements = vec![(
                        SCHEMA_STEP_SOURCE_GUARD.to_owned(),
                        params!(OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE),
                    )];
                    if !columns.first().is_some_and(|row| row.count == 1) {
                        statements.push((
                            "ALTER TABLE offline_packages ADD COLUMN audio_recipe TEXT".to_owned(),
                            params!(),
                        ));
                    }
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(), params!(OFFLINE_AUDIO_SCHEMA_VERSION, now, OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.client().txn("migrate_schema", statements).await;
                    self.settle_migration_attempt(OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> = vec![(
                        SCHEMA_STEP_SOURCE_GUARD.to_owned(),
                        params!(COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE),
                    )];
                    statements.extend(
                        super::background_jobs::COPY_OUTPUT_SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!())),
                    );
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(), params!(COPY_OUTPUT_SCHEMA_VERSION, now, COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.client().txn("migrate_schema", statements).await;
                    self.settle_migration_attempt(COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    admit_schema_migration(admission)?;
                    let attempt = self.client().txn("migrate_schema", [
                        (SCHEMA_STEP_SOURCE_GUARD, params!(CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE)),
                        (super::candidate_recovery::SCHEMA, params!()),
                        ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3", params!(CANDIDATE_RECOVERY_SCHEMA_VERSION, now, CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE)),
                    ]).await;
                    self.settle_migration_attempt(
                        CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<(String, hiqlite::Params)> = vec![(
                        SCHEMA_STEP_SOURCE_GUARD.to_owned(),
                        params!(ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE),
                    )];
                    statements.extend(
                        super::background_jobs::ENCODED_OUTPUT_SCHEMA
                            .split("-- next statement\n")
                            .map(|sql| (sql.to_owned(), params!())),
                    );
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(), params!(ENCODED_OUTPUT_SCHEMA_VERSION, now, ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.client().txn("migrate_schema", statements).await;
                    self.settle_migration_attempt(ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(JELLYFIN_IDENTITY_SCHEMA_MIGRATION_SOURCE) => {
                    admit_schema_migration(admission)?;
                    for result in self
                        .client()
                        .batch(
                            "migrate_schema",
                            super::jellyfin_identity::JELLYFIN_IDENTITY_SCHEMA,
                        )
                        .await?
                    {
                        result.map_err(database_error)?;
                    }
                    admit_schema_migration(admission)?;
                    let now = self.now()?;
                    let attempt = self.client().txn("migrate_schema", vec![("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(), params!(JELLYFIN_IDENTITY_SCHEMA_VERSION,now,JELLYFIN_IDENTITY_SCHEMA_MIGRATION_SOURCE))]).await;
                    self.settle_migration_attempt(
                        JELLYFIN_IDENTITY_SCHEMA_MIGRATION_SOURCE,
                        attempt,
                    )
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(JELLYFIN_LOGIN_SCHEMA_MIGRATION_SOURCE) => {
                    admit_schema_migration(admission)?;
                    for result in self
                        .client()
                        .batch(
                            "migrate_schema",
                            super::jellyfin_login::JELLYFIN_LOGIN_SCHEMA,
                        )
                        .await?
                    {
                        result.map_err(database_error)?;
                    }
                    admit_schema_migration(admission)?;
                    let now = self.now()?;
                    let attempt = self.client().txn("migrate_schema", vec![("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),params!(JELLYFIN_LOGIN_SCHEMA_VERSION,now,JELLYFIN_LOGIN_SCHEMA_MIGRATION_SOURCE))]).await;
                    self.settle_migration_attempt(JELLYFIN_LOGIN_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(JELLYFIN_PLAY_SCHEMA_MIGRATION_SOURCE) => {
                    admit_schema_migration(admission)?;
                    for result in self
                        .client()
                        .batch("migrate_schema", super::jellyfin_play::SCHEMA)
                        .await?
                    {
                        result.map_err(database_error)?;
                    }
                    admit_schema_migration(admission)?;
                    let now = self.now()?;
                    let attempt = self.client().txn("migrate_schema", vec![("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),params!(JELLYFIN_PLAY_SCHEMA_VERSION,now,JELLYFIN_PLAY_SCHEMA_MIGRATION_SOURCE))]).await;
                    self.settle_migration_attempt(JELLYFIN_PLAY_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(JELLYFIN_WATCH_SCHEMA_MIGRATION_SOURCE) => {
                    let columns = self
                        .client()
                        // authority: the manual-edit schema and marker migrate atomically even after partial setup or another coordinator.
                        .query_consistent_map::<super::jellyfin_watch::ColumnRow, _>(
                            "migrate_schema",
                            "SELECT name FROM pragma_table_info('watch_state')",
                            params!(),
                        )
                        .await?;
                    let mut statements = super::jellyfin_watch::migration_statements(&columns);
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),params!(JELLYFIN_WATCH_SCHEMA_VERSION,self.now()?,JELLYFIN_WATCH_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.client().txn("migrate_schema", statements).await;
                    self.settle_migration_attempt(JELLYFIN_WATCH_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                // Each new step runs in its own boxed future. This chain is one
                // async fn with an arm per version, and in debug builds every
                // inline arm's temporaries widen the frame that polls it; the
                // daemon join test thread had no headroom left for two more.
                SchemaMigrationAction::MigrateFrom(
                    QUALITY_CANCELLATION_SCHEMA_MIGRATION_SOURCE,
                ) => {
                    Box::pin(self.migrate_additive_schema_step(
                        admission,
                        super::quality_cancellation::QUALITY_CANCELLATION_SCHEMA,
                        QUALITY_CANCELLATION_SCHEMA_MIGRATION_SOURCE,
                        QUALITY_CANCELLATION_SCHEMA_VERSION,
                    ))
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(QUALITY_LEDGER_SCHEMA_MIGRATION_SOURCE) => {
                    Box::pin(self.migrate_additive_schema_step(
                        admission,
                        super::quality_ledger::SCHEMA,
                        QUALITY_LEDGER_SCHEMA_MIGRATION_SOURCE,
                        QUALITY_LEDGER_SCHEMA_VERSION,
                    ))
                    .await?;
                }
                SchemaMigrationAction::MigrateFrom(SHARING_SCHEMA_MIGRATION_SOURCE) => {
                    let now = self.now()?;
                    let mut statements: Vec<_> =
                        super::hiqlite_library_channels::split_schema_statements(
                            super::sharing::SCHEMA,
                        )
                        .into_iter()
                        .map(|s| (s, params!()))
                        .collect();
                    statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton=1 AND schema_version=$3".into(),
                        params!(SHARING_SCHEMA_VERSION,now,SHARING_SCHEMA_MIGRATION_SOURCE)));
                    admit_schema_migration(admission)?;
                    let attempt = self.schema_migration_transaction(statements).await;
                    self.settle_migration_attempt(SHARING_SCHEMA_MIGRATION_SOURCE, attempt)
                        .await?;
                }
                SchemaMigrationAction::MigrateFrom(SHARING_SCHEMA_VERSION) => {
                    Box::pin(self.migrate_sharing_ingress_custody(admission)).await?;
                }
                SchemaMigrationAction::MigrateFrom(version) => {
                    return Err(StoreError::Migration(format!(
                        "cluster schema {version} has no migration implementation"
                    )));
                }
            }
        }
    }

    async fn has_offline_stored_subtitle_column(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed column shape fences the offline receipt migration.
            .query_consistent_map::<CountRow, _>(
                "has_offline_stored_subtitle_column",
                "SELECT count(*) AS count FROM pragma_table_info('offline_packages') \
             WHERE name = 'subtitle_cache_identity' AND upper(type) = 'TEXT' AND \"notnull\" = 0",
                params!(),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == 1))
    }

    async fn install_offline_stored_subtitle_column(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_offline_stored_subtitle_column().await? {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction(vec![(
                super::OFFLINE_STORED_SUBTITLE_COLUMN.to_owned(),
                params!(),
            )])
            .await;
        if self.has_offline_stored_subtitle_column().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "offline stored subtitle column is missing".to_owned(),
        ))
    }

    /// Remote has an adjunct version because81/82 are frozen Source lifecycle
    /// ordinals. Install only at bootstrap/daemon migration, never maintenance.
    async fn remote_schema_current(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: installed schema shape and marker fence adjunct migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "remote_schema_current",
                super::remote::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        if !super::remote::verify_shape(&shape)? {
            return Ok(false);
        }
        let rows = self
            .client()
            // authority: installed schema shape and marker fence adjunct migration and admission.
            .query_consistent_map::<CountRow, _>(
                "remote_schema_current",
                "SELECT count(*) AS count FROM remote_schema WHERE singleton=1 AND version=1",
                params!(),
            )
            .await?;
        if !matches!(rows.as_slice(),[r] if r.count==1) {
            return Err(StoreError::Migration(
                "incompatible Cinema remote version".into(),
            ));
        }
        Ok(true)
    }

    #[cfg(feature = "hiqlite-contract-tests")]
    pub async fn validation_install_remote_schema(&self, denied: bool) -> Result<(), StoreError> {
        let admission = || {
            if denied {
                Err(StoreError::Migration("fixture denied migration".into()))
            } else {
                Ok(())
            }
        };
        self.install_remote_schema(Some(&admission)).await
    }

    async fn install_remote_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.remote_schema_current().await? {
            return Ok(());
        }
        let mut statements = super::remote::SCHEMA
            .iter()
            .map(|(_, sql)| (sql.to_string(), params!()))
            .collect::<Vec<_>>();
        statements.push(("INSERT INTO remote_schema VALUES(1,1)".into(), params!()));
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        // Consistent settlement handles concurrent installs and unknown commit:
        // absence/partial shape can never be called successfully installed.
        if self.remote_schema_current().await? {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "Cinema remote schema install did not settle".into(),
        ))
    }

    async fn source_arbitration_layout_has_v1_marker(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::background_jobs_resources::source_arbitration_objects()?;
        let names = expected
            .iter()
            .map(|(name, _)| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        // authority: all canonical source-owner objects must match the committed extension, not just its singleton marker.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("source_arbitration_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        let rows = installed
            .iter()
            .map(|row| (row.name.clone(), row.sql.clone()))
            .collect::<Vec<_>>();
        if !super::source_leases::accepts_extension_shape(&rows, &expected) {
            return Err(StoreError::Migration(
                "foreground source arbitration extension has incompatible shape".into(),
            ));
        }
        Ok(Some(
            rows.iter()
                .any(|(name, _)| name == "background_source_schema"),
        ))
    }

    async fn source_arbitration_shape(&self) -> Result<Option<bool>, StoreError> {
        let Some(has_v1_marker) = self.source_arbitration_layout_has_v1_marker().await? else {
            return Ok(None);
        };
        if !has_v1_marker {
            return Ok(Some(self.source_leases_schema_version().await? == Some(3)));
        }
        let marker = self
            .client()
            // authority: reader admission requires the committed source-arbitration singleton.
            .query_consistent_map::<CountRow, _>(
                "source_arbitration_shape",
                "SELECT count(*) AS count FROM background_source_schema WHERE singleton=1 AND version=1",
                params!(),
            )
            .await;
        match marker {
            Ok(rows) => Ok(Some(matches!(rows.as_slice(), [row] if row.count == 1))),
            Err(error) => {
                // Another startup may have contracted since our catalogue read.
                // Only the exact contracted layout can settle a vanished v1 marker.
                if self.source_arbitration_layout_has_v1_marker().await? == Some(false)
                    && self.source_leases_schema_version().await? == Some(3)
                {
                    Ok(Some(true))
                } else {
                    Err(error)
                }
            }
        }
    }

    async fn install_source_arbitration_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.source_arbitration_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "foreground source arbitration marker missing".into(),
                ))
            }
            None => {}
        }
        let expected = super::background_jobs_resources::source_arbitration_objects()?;
        let names = expected
            .iter()
            .map(|(name, _)| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        let mut statements=vec![(format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({names})) THEN 1 ELSE json('source arbitration extension raced') END"),params!())];
        statements.extend(
            super::background_jobs_resources::SOURCE_ARBITRATION_SCHEMA
                .split("-- next statement\n")
                .filter(|sql| !sql.trim().is_empty())
                .map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.source_arbitration_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "foreground source arbitration extension did not settle".into(),
        ))
    }

    /// D3t extension: the planning-key triggers and their marker. `None` when
    /// none of the objects exist, `Some(true)` when all match exactly and the
    /// marker is committed; a partial or mutated shape is refused.
    async fn playback_input_keys_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::playback_input_keys::schema_objects()?;
        let names = expected
            .iter()
            .map(|(name, _)| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        // authority: the planning-key triggers must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("playback_input_keys_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "playback input keys extension has incompatible shape".into(),
            ));
        }
        // authority: the committed marker closes the extension; shape alone is not admission.
        let marker=self.client().query_consistent_map::<CountRow,_>("playback_input_keys_shape", "SELECT count(*) AS count FROM playback_input_keys_schema WHERE singleton=1 AND version>=1",params!()).await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    /// The device-capability extension (Curator ADR 0031 §5): its table,
    /// index and marker. `None` when none exist, `Some(true)` when all match
    /// exactly and the marker is committed; a partial shape is refused.
    async fn playback_device_caps_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::playback_device_caps::schema_objects()?;
        let names = super::playback_device_caps::object_name_list();
        // authority: the device-capability objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("playback_device_caps_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "playback device caps extension has incompatible shape".into(),
            ));
        }
        // authority: the committed marker closes the extension; shape alone is not admission.
        let marker=self.client().query_consistent_map::<CountRow,_>("playback_device_caps_shape", "SELECT count(*) AS count FROM playback_device_caps_schema WHERE singleton=1 AND version>=1",params!()).await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_playback_device_caps_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.playback_device_caps_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "playback device caps marker missing".into(),
                ))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('playback device caps extension raced') END",super::playback_device_caps::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements.extend(
            super::playback_device_caps::statements().map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.playback_device_caps_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "playback device caps extension did not settle".into(),
        ))
    }

    /// The generated-HDR10+ extension: its table and marker. `None` when
    /// none exist, `Some(true)` when all match exactly and the marker is
    /// committed; a partial shape is refused.
    async fn hdr10plus_generated_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::hdr10plus_generated::schema_objects()?;
        let names = super::hdr10plus_generated::object_name_list();
        // authority: the generated-HDR10+ objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("hdr10plus_generated_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "generated HDR10+ extension has incompatible shape".into(),
            ));
        }
        // authority: the committed marker closes the extension; shape alone is not admission.
        let marker=self.client().query_consistent_map::<CountRow,_>("hdr10plus_generated_shape", "SELECT count(*) AS count FROM hdr10plus_generated_schema WHERE singleton=1 AND version>=1",params!()).await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_hdr10plus_generated_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.hdr10plus_generated_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "generated HDR10+ marker missing".into(),
                ))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('generated HDR10+ extension raced') END",super::hdr10plus_generated::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements.extend(
            super::hdr10plus_generated::statements().map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.hdr10plus_generated_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "generated HDR10+ extension did not settle".into(),
        ))
    }

    /// The authored-HDR10+ extension: its table and marker. `None` when
    /// none exist, `Some(true)` when all match exactly and the marker is
    /// committed; a partial shape is refused.
    async fn hdr10plus_authored_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::hdr10plus_authored::schema_objects()?;
        let names = super::hdr10plus_authored::object_name_list();
        // authority: the authored-HDR10+ objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("hdr10plus_authored_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "authored HDR10+ extension has incompatible shape".into(),
            ));
        }
        // authority: the committed marker closes the extension; shape alone is not admission.
        let marker=self.client().query_consistent_map::<CountRow,_>("hdr10plus_authored_shape", "SELECT count(*) AS count FROM hdr10plus_authored_schema WHERE singleton=1 AND version>=1",params!()).await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_hdr10plus_authored_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.hdr10plus_authored_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "authored HDR10+ marker missing".into(),
                ))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('authored HDR10+ extension raced') END",super::hdr10plus_authored::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements
            .extend(super::hdr10plus_authored::statements().map(|sql| (sql.to_owned(), params!())));
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.hdr10plus_authored_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "authored HDR10+ extension did not settle".into(),
        ))
    }

    /// The title-logo extension: its table and marker. `None` when
    /// none exist, `Some(true)` when all match exactly and the marker is
    /// committed; a partial shape is refused.
    async fn title_logos_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::title_logos::schema_objects()?;
        let names = super::title_logos::object_name_list();
        // authority: the title-logo objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("title_logos_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "title logo extension has incompatible shape".into(),
            ));
        }
        let marker = self
            .client()
            // authority: the committed marker closes the extension; shape alone is not admission.
            .query_consistent_map::<CountRow, _>(
                "title_logos_shape",
                "SELECT count(*) AS count FROM title_logos_schema WHERE singleton=1 AND version>=1",
                params!(),
            )
            .await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_title_logos_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.title_logos_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => return Err(StoreError::Migration("title logo marker missing".into())),
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('title logo extension raced') END",super::title_logos::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements.extend(super::title_logos::statements().map(|sql| (sql.to_owned(), params!())));
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.title_logos_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "title logo extension did not settle".into(),
        ))
    }

    /// The user-identity extension: its table, triggers and marker. `None` when
    /// none exist, `Some(true)` when all match exactly and the marker is
    /// committed; a partial shape is refused.
    async fn user_identity_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::user_identity::schema_objects()?;
        let names = super::user_identity::object_name_list();
        // authority: the user-identity objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("user_identity_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "user identity extension has incompatible shape".into(),
            ));
        }
        let marker = self
            .client()
            // authority: the committed marker closes the extension; shape alone is not admission.
            .query_consistent_map::<CountRow, _>(
                "user_identity_shape",
                "SELECT count(*) AS count FROM user_identity_schema marker JOIN user_identity_r1 mark USING(singleton) WHERE marker.singleton=1 AND marker.version>=1",
                params!(),
            )
            .await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_user_identity_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.user_identity_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration("user identity marker missing".into()))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('user identity extension raced') END",super::user_identity::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements
            .extend(super::user_identity::statements().map(|sql| (sql.to_owned(), params!())));
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.user_identity_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "user identity extension did not settle".into(),
        ))
    }

    /// The fresh-index-files extension: its table, index, triggers and
    /// marker. `None` when none exist, `Some(true)` when all match exactly
    /// and the marker is committed; a partial shape is refused.
    async fn fragment_index_fresh_shape(&self) -> Result<Option<bool>, StoreError> {
        let expected = super::fragment_index_fresh::schema_objects()?;
        let names = super::fragment_index_fresh::object_name_list();
        // authority: the fresh-index-files objects must match the committed extension exactly before the shape is trusted.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("fragment_index_fresh_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.is_empty() {
            return Ok(None);
        }
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "fresh index files extension has incompatible shape".into(),
            ));
        }
        // authority: the committed marker closes the extension; shape alone is not admission.
        let marker=self.client().query_consistent_map::<CountRow,_>("fragment_index_fresh_shape", "SELECT count(*) AS count FROM fragment_index_fresh_schema WHERE singleton=1 AND version>=1",params!()).await?;
        Ok(Some(matches!(marker.as_slice(),[row] if row.count==1)))
    }

    async fn install_fragment_index_fresh_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.fragment_index_fresh_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "fresh index files marker missing".into(),
                ))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('fresh index files extension raced') END",super::fragment_index_fresh::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements.extend(
            super::fragment_index_fresh::statements().map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.fragment_index_fresh_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "fresh index files extension did not settle".into(),
        ))
    }

    async fn install_playback_input_keys_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        match self.playback_input_keys_shape().await? {
            Some(true) => return Ok(()),
            Some(false) => {
                return Err(StoreError::Migration(
                    "playback input keys marker missing".into(),
                ))
            }
            None => {}
        }
        let raced=format!("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name IN ({})) THEN 1 ELSE json('playback input keys extension raced') END",super::playback_input_keys::object_name_list());
        let mut statements = vec![(raced, params!())];
        statements.extend(
            super::playback_input_keys::SCHEMA
                .split("-- next statement\n")
                .filter(|sql| !sql.trim().is_empty())
                .map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.playback_input_keys_shape().await? == Some(true) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "playback input keys extension did not settle".into(),
        ))
    }

    async fn analysis_coordination_shape(&self) -> Result<bool, StoreError> {
        // authority: a marker plus canonical objects fences adjunct admission.
        let marker = self.client().query_consistent_map::<CountRow,_>("analysis_coordination_shape", "SELECT count(*) AS count FROM sqlite_master WHERE type='table' AND name='analysis_coordination_schema'",params!()).await?;
        if !matches!(marker.as_slice(),[row] if row.count==1) {
            return Ok(false);
        }
        let expected = super::analysis_coordination::schema_objects()?;
        let names = expected
            .iter()
            .map(|(name, _)| format!("'{}'", name.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(",");
        // authority: unknown/mutated coordination objects are not inferred safe.
        let installed=self.client().query_consistent_map::<RemoteShapeRow,_>("analysis_coordination_shape", format!("SELECT name,COALESCE(sql,'') AS sql FROM sqlite_master WHERE name IN ({names}) ORDER BY name"),params!()).await?;
        if installed.len() != expected.len()
            || installed
                .iter()
                .zip(&expected)
                .any(|(row, (name, sql))| row.name != *name || row.sql != *sql)
        {
            return Err(StoreError::Migration(
                "analysis coordination extension has incompatible shape".into(),
            ));
        }
        // authority: protocol marker and shape are checked together at startup.
        let marker=self.client().query_consistent_map::<CountRow,_>("analysis_coordination_shape", "SELECT count(*) AS count FROM analysis_coordination_schema WHERE singleton=1 AND version=1",params!()).await?;
        if !matches!(marker.as_slice(),[row] if row.count==1) {
            return Err(StoreError::Migration(
                "analysis coordination marker missing".into(),
            ));
        }
        Ok(true)
    }
    async fn install_analysis_coordination_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        if self.analysis_coordination_shape().await? {
            return Ok(());
        }
        let mut statements=vec![("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='analysis_coordination_schema') THEN 1 ELSE json('analysis coordination extension raced') END".to_owned(),params!())];
        statements.extend(
            super::analysis_coordination::SCHEMA
                .split("-- next statement\n")
                .filter(|sql| !sql.trim().is_empty())
                .map(|sql| (sql.to_owned(), params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.analysis_coordination_shape().await? {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "analysis coordination extension did not settle".into(),
        ))
    }

    async fn subtitle_managed_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: current schema shape decides whether replicated DDL may run.
            .query_consistent_map::<RemoteShapeRow, _>(
                "subtitle_managed_schema_version",
                super::subtitle_managed_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::subtitle_managed_schema::version(&shape)?;
        if let Some(version) = version {
            let rows = self
                .client()
                // authority: the installed marker must agree with the current replicated shape.
                .query_consistent_map::<CountRow, _>("subtitle_managed_schema_version", 
                    "SELECT count(*) AS count FROM subtitle_managed_schema WHERE singleton=1 AND version=$1",
                    params!(version),
                )
                .await?;
            if !matches!(rows.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "managed subtitle schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }
    async fn install_subtitle_managed_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let version = self.subtitle_managed_schema_version().await?;
        if version == Some(7) {
            return Ok(());
        }
        if version.is_none() {
            let statements = super::subtitle_managed_schema::statements()
                .into_iter()
                .map(|sql| (sql, params!()))
                .collect::<Vec<_>>();
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if self.subtitle_managed_schema_version().await?.is_none() {
                result?;
                return Err(StoreError::Migration(
                    "managed subtitle schema install did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(1) {
            let mut statements = vec![(
                super::subtitle_managed_schema::RESOURCE_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::resource_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::resource_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if self.subtitle_managed_schema_version().await? == Some(1) {
                result?;
                return Err(StoreError::Migration(
                    "managed resource schema upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(2) {
            let mut statements = vec![(
                super::subtitle_managed_schema::ARTIFACT_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::artifact_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::artifact_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if self.subtitle_managed_schema_version().await? == Some(2) {
                result?;
                return Err(StoreError::Migration(
                    "managed artifact schema upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(3) {
            let mut statements = vec![(
                super::subtitle_managed_schema::PREPARED_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::prepared_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::prepared_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if !matches!(self.subtitle_managed_schema_version().await?, Some(4..=7)) {
                result?;
                return Err(StoreError::Migration(
                    "managed prepared-artifact schema upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(4) {
            let mut statements = vec![(
                super::subtitle_managed_schema::TARGETED_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::targeted_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::targeted_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if !matches!(self.subtitle_managed_schema_version().await?, Some(5..=7)) {
                result?;
                return Err(StoreError::Migration(
                    "managed targeted-probe schema upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(5) {
            let mut statements = vec![(
                super::subtitle_managed_schema::PUBLISH_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::publish_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::publish_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if !matches!(self.subtitle_managed_schema_version().await?, Some(6 | 7)) {
                result?;
                return Err(StoreError::Migration(
                    "fragment publisher resource upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(6) {
            let mut statements = vec![(
                super::subtitle_managed_schema::FILE_ROOT_GUARD.to_owned(),
                params!(super::subtitle_managed_schema::file_root_predecessor_view()),
            )];
            statements.extend(
                super::subtitle_managed_schema::file_root_statements()
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let result = self.schema_migration_transaction(statements).await;
            if self.subtitle_managed_schema_version().await? != Some(7) {
                result?;
                return Err(StoreError::Migration(
                    "file-root resource upgrade did not settle".into(),
                ));
            }
        }
        if self.subtitle_managed_schema_version().await? == Some(7) {
            return Ok(());
        }
        Err(StoreError::Migration(
            "managed resource schema upgrade did not settle".into(),
        ))
    }

    async fn subtitle_translation_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed translation shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "subtitle_translation_schema_version",
                super::subtitle_translation_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::subtitle_translation_schema::version(&shape)?;
        if version.is_some() {
            // authority: admission must observe the committed singleton marker paired with the extension shape.
            let rows=self.client().query_consistent_map::<CountRow,_>("subtitle_translation_schema_version", "SELECT count(*) AS count FROM subtitle_translation_schema WHERE singleton=1 AND version=1",params!()).await?;
            if !matches!(rows.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "progressive translation subtitle schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }
    async fn ai_subtitle_compat_installed(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed bridge shape fences the first policy switch.
            .query_consistent_map::<RemoteShapeRow, _>(
                "ai_subtitle_compat_installed",
                super::ai_subtitle_compat::SHAPE_SQL,
                params!(),
            )
            .await?;
        super::ai_subtitle_compat::installed(
            &rows
                .into_iter()
                .map(|r| (r.name, r.sql))
                .collect::<Vec<_>>(),
        )
    }

    async fn install_subtitle_translation_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let bridge = self.ai_subtitle_compat_installed().await?;
        let current = self.subtitle_translation_schema_version().await?;
        if current == Some(6) && bridge {
            return Ok(());
        }
        let finish = super::subtitle_translation_schema::finish_statements;
        let provisional = || {
            super::subtitle_translation_schema::provisional_statements()
                .chain(super::subtitle_translation_schema::unconfirmed_statements())
        };
        let mut statements = if bridge {
            Vec::new()
        } else {
            super::ai_subtitle_compat::install_statements()
        };
        let migration = match current {
            Some(0) => super::subtitle_translation_schema::retarget_statements()
                .into_iter()
                .chain(super::subtitle_translation_schema::continuity_statements())
                .chain(super::subtitle_translation_schema::authority_statements())
                .chain(finish())
                .chain(provisional())
                .collect(),
            Some(1) => super::subtitle_translation_schema::continuity_statements()
                .into_iter()
                .chain(super::subtitle_translation_schema::authority_statements())
                .chain(finish())
                .chain(provisional())
                .collect(),
            Some(2) => super::subtitle_translation_schema::authority_statements()
                .into_iter()
                .chain(finish())
                .chain(provisional())
                .collect(),
            Some(3) => finish().chain(provisional()).collect(),
            // The finish shape already superseded the legacy jobs.
            Some(4) => provisional().collect(),
            Some(5) => super::subtitle_translation_schema::unconfirmed_statements().collect(),
            Some(6) => Vec::new(),
            _ => super::subtitle_translation_schema::statements(),
        };
        if !migration.is_empty() {
            let finished = matches!(current, Some(4 | 5));
            statements.extend(migration);
            if !finished {
                statements
                    .push(super::subtitle_translation_schema::SUPERSEDE_LEGACY_JOBS.to_owned());
            }
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction(statements.into_iter().map(|sql| (sql, params!())))
            .await;
        if self.subtitle_translation_schema_version().await? == Some(6)
            && self.ai_subtitle_compat_installed().await?
        {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "progressive translation subtitle schema install did not settle".into(),
        ))
    }

    async fn subtitle_text_translation_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed translation shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "subtitle_text_translation_schema_version",
                super::subtitle_text_translation_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::subtitle_text_translation_schema::version(&shape)?;
        if version == Some(1) {
            // authority: admission must observe the committed singleton marker paired with the extension shape.
            let rows=self.client().query_consistent_map::<CountRow,_>("subtitle_text_translation_schema_version", "SELECT count(*) AS count FROM subtitle_text_translation_schema WHERE singleton=1 AND version=1",params!()).await?;
            if !matches!(rows.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "text translation subtitle schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }
    async fn install_subtitle_text_translation_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.subtitle_text_translation_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::subtitle_text_translation_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.subtitle_text_translation_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "text translation subtitle schema install did not settle".into(),
        ))
    }

    async fn shared_caption_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed translation shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "shared_caption_schema_version",
                super::shared_caption_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::shared_caption_schema::version(&shape)?;
        if version == Some(1) {
            // authority: admission must observe the committed singleton marker paired with the extension shape.
            let rows=self.client().query_consistent_map::<CountRow,_>("shared_caption_schema_version", "SELECT count(*) AS count FROM shared_caption_schema WHERE singleton=1 AND version=1",params!()).await?;
            if !matches!(rows.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "Shared caption read schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }
    async fn install_shared_caption_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.shared_caption_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::shared_caption_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.shared_caption_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "Shared caption read schema install did not settle".into(),
        ))
    }

    async fn subtitle_engine_receipts_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed extension shape fences its install.
            .query_consistent_map::<RemoteShapeRow, _>(
                "subtitle_engine_receipts_schema_version",
                super::subtitle_engine_receipts_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::subtitle_engine_receipts_schema::version(&shape)?;
        if version == Some(1) {
            // authority: admission must observe the committed singleton marker paired with the extension shape.
            let rows=self.client().query_consistent_map::<CountRow,_>("subtitle_engine_receipts_schema_version", "SELECT count(*) AS count FROM subtitle_engine_receipts_schema WHERE singleton=1 AND version=1",params!()).await?;
            if !matches!(rows.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "Speech engine receipt schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }
    async fn install_subtitle_engine_receipts_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.subtitle_engine_receipts_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::subtitle_engine_receipts_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.subtitle_engine_receipts_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "Speech engine receipt schema install did not settle".into(),
        ))
    }

    async fn dv_title_jobs_catalogue_version(&self) -> Result<Option<i64>, StoreError> {
        // authority: committed extension shape and marker fence title-job migration.
        let rows = self
            .client()
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_title_jobs_schema_version",
                super::dv_title_jobs_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        super::dv_title_jobs_schema::version(&shape)
    }

    async fn dv_title_jobs_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let Some(version) = self.dv_title_jobs_catalogue_version().await? else {
            return Ok(None);
        };
        let rows = self
            .client()
            // A concurrent migration can commit between the catalogue and marker reads.
            .query_consistent_map::<CountRow, _>(
                "dv_title_jobs_schema_version",
                "SELECT version AS count FROM dv_title_jobs_schema WHERE singleton=1",
                params!(),
            )
            .await?;
        match rows.as_slice() {
            [row] if row.count == version => Ok(Some(version)),
            [row]
                if version < super::dv_title_jobs_schema::VERSION
                    && row.count == super::dv_title_jobs_schema::VERSION
                    && self.dv_title_jobs_catalogue_version().await?
                        == Some(super::dv_title_jobs_schema::VERSION) =>
            {
                Ok(Some(super::dv_title_jobs_schema::VERSION))
            }
            _ => Err(StoreError::Migration(
                "title jobs marker does not match catalogue".into(),
            )),
        }
    }

    async fn install_dv_title_jobs_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let version = self.dv_title_jobs_schema_version().await?;
        if version == Some(super::dv_title_jobs_schema::VERSION) {
            return Ok(());
        }
        let statements = super::dv_title_jobs_schema::migration_statements(version)
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.dv_title_jobs_schema_version().await? == Some(super::dv_title_jobs_schema::VERSION)
        {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "title jobs schema install did not settle".into(),
        ))
    }

    async fn playback_handoffs_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed handoff shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "playback_handoffs_schema_version",
                super::playback_handoffs::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::playback_handoffs::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "playback_handoffs_schema_version",
                    super::playback_handoffs::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "playback handoff schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_playback_handoffs_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.playback_handoffs_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::playback_handoffs::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.playback_handoffs_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "playback handoff schema install did not settle".into(),
        ))
    }

    async fn device_sign_ins_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed device sign-in shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "device_sign_ins_schema_version",
                super::device_sign_ins::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::device_sign_ins::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "device_sign_ins_schema_version",
                    super::device_sign_ins::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "device sign-in schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_device_sign_ins_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.device_sign_ins_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::device_sign_ins::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.device_sign_ins_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "device sign-in schema install did not settle".into(),
        ))
    }

    async fn has_device_sign_in_nearby_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed nearby table fences its own install and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "device_sign_in_nearby_schema",
                super::device_sign_ins::NEARBY_SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        super::device_sign_ins::nearby_installed(&shape)
    }

    /// The nearby prompt's table beside `device_sign_ins`.
    async fn install_device_sign_in_nearby_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_device_sign_in_nearby_schema().await? {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction([(super::device_sign_ins::NEARBY_SCHEMA, params!())])
            .await;
        if self.has_device_sign_in_nearby_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "device sign-in nearby schema install did not settle".into(),
        ))
    }

    async fn access_tokens_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed access-token shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "access_tokens_schema_version",
                super::access_tokens::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::access_tokens::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "access_tokens_schema_version",
                    super::access_tokens::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "access token schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_access_tokens_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.access_tokens_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::access_tokens::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.access_tokens_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "access token schema install did not settle".into(),
        ))
    }

    async fn apply_indexes_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed apply-index shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "apply_indexes_schema_version",
                super::apply_indexes::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::apply_indexes::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "apply_indexes_schema_version",
                    super::apply_indexes::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "apply index schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    /// Indexes for lookups replicated applies make on every node. They read
    /// tables the frozen ladder already installed, so they come after every
    /// other extension except the source-lease step.
    async fn install_apply_indexes_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.apply_indexes_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::apply_indexes::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.apply_indexes_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "apply index schema install did not settle".into(),
        ))
    }

    async fn analysis_history_sweep_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed history-sweep shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "analysis_history_sweep_schema_version",
                super::analysis_history_sweep::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        if super::analysis_history_sweep::version(&shape)?.is_none() {
            return Ok(None);
        }
        // The marker and cursor tables exist, so both facts can come from one
        // statement: a peer's upgrade may have committed since the read above.
        let rows = self
            .client()
            // authority: admission must observe the committed marker and cursor paired with the shape.
            .query_consistent_map::<MarkedShapeRow, _>(
                "analysis_history_sweep_schema_version",
                super::analysis_history_sweep::snapshot_sql(),
                params!(),
            )
            .await?;
        let marker = rows.first().map_or(0, |row| row.marker);
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        super::analysis_history_sweep::marked_version(&shape, marker)
    }

    /// Terminal analysis history swept behind a replicated cursor. It
    /// replaces the trigger the frozen ladder's v47 step published, under
    /// the same name; version 2 carries the whole retention rule, and version
    /// 3 installs only once command dispatch has recreated version 2.
    async fn install_analysis_history_sweep_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
        target: i64,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let current = self.analysis_history_sweep_schema_version().await?;
        if current >= Some(target) {
            return Ok(());
        }
        let statements = super::analysis_history_sweep::migration_statements(current, target)
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.analysis_history_sweep_schema_version().await? >= Some(target) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "terminal history sweep schema install did not settle".into(),
        ))
    }

    async fn background_job_dispatch_installed(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed dispatch schema must be present before a new writer serves.
            .query_consistent_map::<RemoteShapeRow, _>(
                "background_job_dispatch_installed",
                super::background_job_dispatch::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        if !super::background_job_dispatch::installed_hiqlite(&shape)? {
            return Ok(false);
        }
        let rows = self
            .client()
            // authority: admission requires the committed migration marker.
            .query_consistent_map::<CountRow, _>(
                "background_job_dispatch_installed",
                super::background_job_dispatch::MARKER_SQL,
                params!(),
            )
            .await?;
        if !matches!(rows.as_slice(), [row] if row.count == 1) {
            return Err(StoreError::Migration(
                "invalid command dispatch marker".into(),
            ));
        }
        Ok(true)
    }

    async fn require_background_job_dispatch(&self) -> Result<(), StoreError> {
        if self.background_job_dispatch_installed().await? {
            return Ok(());
        }
        Err(StoreError::Migration(
            "command dispatch migration has not been committed by a voter".into(),
        ))
    }

    async fn install_background_job_dispatch(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.background_job_dispatch_installed().await? {
            return Ok(());
        }
        let statements = super::background_job_dispatch::hiqlite_statements()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.background_job_dispatch_installed().await? {
            return Ok(());
        }
        result?;
        self.require_background_job_dispatch().await
    }

    async fn delegation_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed handoff shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "delegation_schema_version",
                super::delegation::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::delegation::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "delegation_schema_version",
                    super::delegation::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "delegated login schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_delegation_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.delegation_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::delegation::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.delegation_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "delegated login schema install did not settle".into(),
        ))
    }

    async fn scan_request_v2_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed sidecar shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "scan_request_v2_schema_version",
                super::scan_request_v2::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::scan_request_v2::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "scan_request_v2_schema_version",
                    super::scan_request_v2::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "scan request v2 schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    /// Contract v2's targeted-scan sidecar: an independently recognized,
    /// additive extension. Nodes that predate it never read or write it.
    async fn install_scan_request_v2_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.scan_request_v2_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::scan_request_v2::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.scan_request_v2_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "scan request v2 schema install did not settle".into(),
        ))
    }

    async fn dv_refit_schema_version(&self) -> Result<Option<i64>, StoreError> {
        // A concurrent upgrade can commit between the catalogue and the
        // marker read; such a read sees an older shape with a newer marker,
        // and reads both again once.
        for _ in 0..2 {
            let rows = self
                .client()
                // authority: committed F+ shape fences extension migration and admission.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "dv_refit_schema_version",
                    super::dv_refit_jobs::SHAPE_SQL,
                    params!(),
                )
                .await?;
            let shape = rows
                .into_iter()
                .map(|r| (r.name, r.sql))
                .collect::<Vec<_>>();
            let Some(version) = super::dv_refit_jobs::version(&shape)? else {
                return Ok(None);
            };
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "dv_refit_schema_version",
                    super::dv_refit_jobs::MARKER_SQL,
                    params!(),
                )
                .await?;
            match rows.as_slice() {
                [row] if row.count == version => return Ok(Some(version)),
                [row] if row.count > version => continue,
                _ => break,
            }
        }
        Err(StoreError::Migration(
            "F+ curve schema marker does not match its catalogue".into(),
        ))
    }

    /// F+ curve fits: an independently recognized, additive extension. Nodes
    /// that predate it never read or write it. A version-1 catalogue is
    /// upgraded in place to the current generation.
    async fn install_dv_refit_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let version = self.dv_refit_schema_version().await?;
        if version == Some(super::dv_refit_jobs::VERSION) {
            return Ok(());
        }
        let statements = super::dv_refit_jobs::migration_statements(version)
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.dv_refit_schema_version().await? == Some(super::dv_refit_jobs::VERSION) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "F+ curve schema install did not settle".into(),
        ))
    }

    async fn analysis_source_scope_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed view shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "analysis_source_scope_schema_version",
                super::analysis_source_scope::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::analysis_source_scope::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "analysis_source_scope_schema_version",
                    super::analysis_source_scope::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "analysis source scope schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    /// Analysis reads only the library root that holds its file: the view
    /// replaced under its own name. Older nodes neither read the marker nor
    /// verify the view; they read the narrowed rows through the same triggers.
    async fn install_analysis_source_scope_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.analysis_source_scope_schema_version().await? == Some(1) {
            return Ok(());
        }
        let mut statements = vec![(
            super::analysis_source_scope::GUARD.to_owned(),
            params!(super::analysis_source_scope::predecessor_view()),
        )];
        statements.extend(
            super::analysis_source_scope::statements()
                .into_iter()
                .map(|sql| (sql, params!())),
        );
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.analysis_source_scope_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "analysis source scope schema install did not settle".into(),
        ))
    }

    async fn has_dv_m7_attempt_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: verify committed attempt-ledger shape before install or settlement.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_m7_attempt_schema",
                super::dv_m7_attempts::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::dv_m7_attempts::has_schema(&shape)
    }

    /// How many of the Activity later-run indexes are installed.
    async fn later_run_index_count(&self) -> Result<i64, StoreError> {
        let rows = self
            .client()
            // authority: the committed catalog decides whether the install is owed.
            .query_consistent_map::<CountRow, _>(
                "later_run_index_count",
                super::background_jobs_observation::LATER_RUN_INDEXES_SQL,
                params!(),
            )
            .await?;
        Ok(rows.first().map_or(0, |row| row.count))
    }

    /// Indexes only, all `IF NOT EXISTS`, for the Activity view's later-run
    /// lookups (SQLite v157): one small Raft entry each voter applies by
    /// building the indexes from its own tables.
    async fn install_later_run_indexes(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        let statements = super::background_jobs_observation::later_run_index_statements();
        admit_schema_migration(admission)?;
        if self.later_run_index_count().await?
            == super::background_jobs_observation::LATER_RUN_INDEX_COUNT
        {
            return Ok(());
        }
        let mut transaction = Vec::with_capacity(statements.len());
        for sql in statements {
            validate_sql(sql)?;
            transaction.push((sql, params!()));
        }
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(transaction).await;
        if self.later_run_index_count().await?
            == super::background_jobs_observation::LATER_RUN_INDEX_COUNT
        {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "activity later-run index install did not settle".into(),
        ))
    }

    async fn has_dvr_recording_airing_index(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed catalog decides whether the index must be installed.
            .query_consistent_map::<CountRow, _>(
                "has_dvr_recording_airing_index",
                "SELECT count(*) AS count FROM sqlite_master WHERE type='index' AND sql=$1",
                params!(crate::dvr::DVR_RECORDING_AIRING_INDEX),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == 1))
    }

    async fn install_dvr_recording_airing_index(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dvr_recording_airing_index().await? {
            return Ok(());
        }
        let sql = crate::dvr::DVR_RECORDING_AIRING_INDEX;
        validate_sql(sql)?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction([(sql, params!())]).await;
        if self.has_dvr_recording_airing_index().await? {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "DVR recording airing index install did not settle".into(),
        ))
    }

    async fn subtitle_translation_index_count(&self) -> Result<i64, StoreError> {
        let [live, jobs] = super::subtitle_translation_indexes::INDEXES;
        let rows = self
            .client()
            // authority: the committed catalog decides whether the indexes must be installed.
            .query_consistent_map::<CountRow, _>(
                "subtitle_translation_index_count",
                "SELECT count(*) AS count FROM sqlite_master WHERE type='index' AND sql IN ($1,$2)",
                params!(live, jobs),
            )
            .await?;
        Ok(rows.first().map_or(0, |row| row.count))
    }

    /// The subtitle scheduling indexes standalone SQLite adds as v163 and
    /// v164. Indexes change no rows and no query names them, so a voter that
    /// has not installed them reads the same results, only more slowly.
    async fn install_subtitle_translation_indexes(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        let wanted = super::subtitle_translation_indexes::INDEXES.len() as i64;
        admit_schema_migration(admission)?;
        if self.subtitle_translation_index_count().await? == wanted {
            return Ok(());
        }
        // A half-installed pair, or an index of the same name with other text,
        // is replaced in the same transaction.
        let statements = [
            "DROP INDEX IF EXISTS live_subtitle_translation_operations",
            "DROP INDEX IF EXISTS background_jobs_subtitle_operation",
        ]
        .into_iter()
        .chain(super::subtitle_translation_indexes::INDEXES)
        .map(|sql| validate_sql(sql).map(|()| (sql, params!())))
        .collect::<Result<Vec<_>, _>>()?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction(statements).await;
        if self.subtitle_translation_index_count().await? == wanted {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "subtitle translation indexes install did not settle".into(),
        ))
    }

    async fn has_maintenance_indexes(&self) -> Result<bool, StoreError> {
        let expected = super::background_job_maintenance_indexes::indexes();
        let statements =
            serde_json::to_string(&expected.iter().map(|(_, sql)| *sql).collect::<Vec<_>>())
                .map_err(|error| StoreError::Task(error.to_string()))?;
        let rows = self
            .client()
            // authority: the committed catalog decides whether the indexes must be installed.
            .query_consistent_map::<CountRow, _>(
                "has_maintenance_indexes",
                "SELECT count(*) AS count FROM sqlite_master WHERE type='index' AND sql IN (SELECT value FROM json_each($1))",
                params!(statements),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == expected.len() as i64))
    }

    /// The queue maintenance indexes standalone SQLite adds as v168. Indexes
    /// change no rows. Only the queue upkeep command names any, and it is not
    /// used on a catalog without them, so such a catalog gives the same
    /// results, only more slowly.
    async fn install_maintenance_indexes(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_maintenance_indexes().await? {
            return Ok(());
        }
        // An index of the same name with other text is replaced in the same
        // transaction.
        let statements = super::background_job_maintenance_indexes::indexes()
            .into_iter()
            .flat_map(|(name, sql)| [format!("DROP INDEX IF EXISTS {name}"), sql.to_owned()])
            .map(|sql| validate_sql(&sql).map(|()| (sql, params!())))
            .collect::<Result<Vec<_>, _>>()?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction(statements).await;
        if self.has_maintenance_indexes().await? {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "maintenance index install did not settle".into(),
        ))
    }

    async fn has_reader_turn_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: every claim reads these tables, so the committed catalog decides.
            .query_consistent_map::<RemoteShapeRow, _>(
                "reader_turn_schema",
                super::reader_turns::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::reader_turns::has_schema(&shape)
    }

    /// Turns at a full disk's readers (standalone v179): two additive tables
    /// and a trigger on `source_leases`. Installed after the lease objects.
    async fn install_reader_turn_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_reader_turn_schema().await? {
            return Ok(());
        }
        let statements = super::reader_turns::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.has_reader_turn_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "reader turn schema install did not settle".into(),
        ))
    }

    async fn has_queue_upkeep(&self) -> Result<bool, StoreError> {
        let expected = super::background_queue_upkeep::objects();
        let statements =
            serde_json::to_string(&expected.iter().map(|(_, _, sql)| *sql).collect::<Vec<_>>())
                .map_err(|error| StoreError::Task(error.to_string()))?;
        let rows = self
            .client()
            // authority: the committed catalog decides whether the command must be installed.
            .query_consistent_map::<CountRow, _>(
                "has_queue_upkeep",
                "SELECT count(*) AS count FROM sqlite_master WHERE sql IN (SELECT value FROM json_each($1))",
                params!(statements),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == expected.len() as i64))
    }

    /// The queue upkeep command standalone SQLite adds as v180. Its searches
    /// name two maintenance indexes, so it follows them.
    async fn install_queue_upkeep(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_queue_upkeep().await? {
            return Ok(());
        }
        // Objects of the same name with other text are replaced in the same
        // transaction. The table keeps no rows, and dropping it drops its
        // triggers.
        let statements = std::iter::once("DROP TABLE IF EXISTS queue_upkeep_commands")
            .chain(
                super::background_queue_upkeep::objects()
                    .into_iter()
                    .map(|(_, _, sql)| sql),
            )
            .map(|sql| validate_sql(sql).map(|()| (sql, params!())))
            .collect::<Result<Vec<_>, _>>()?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction(statements).await;
        if self.has_queue_upkeep().await? {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "queue upkeep install did not settle".into(),
        ))
    }

    async fn has_analysis_ready_interest(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed catalog decides whether the trigger must be installed.
            .query_consistent_map::<CountRow, _>(
                "has_analysis_ready_interest",
                "SELECT count(*) AS count FROM sqlite_master WHERE type='trigger' AND sql=$1",
                params!(super::analysis_ready_interest::statements()[0]),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == 1))
    }

    /// The trigger standalone SQLite adds as v181, with its one-time repair of
    /// rows stranded before it.
    async fn install_analysis_ready_interest(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_analysis_ready_interest().await? {
            return Ok(());
        }
        let statements =
            std::iter::once("DROP TRIGGER IF EXISTS analysis_ready_settles_build_interest")
                .chain(super::analysis_ready_interest::statements())
                .map(|sql| validate_sql(sql).map(|()| (sql, params!())))
                .collect::<Result<Vec<_>, _>>()?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction(statements).await;
        if self.has_analysis_ready_interest().await? {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "analysis ready interest install did not settle".into(),
        ))
    }

    async fn has_waiter_consumer_index(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: the committed catalog decides whether the index must be installed.
            .query_consistent_map::<CountRow, _>(
                "has_waiter_consumer_index",
                "SELECT count(*) AS count FROM sqlite_master WHERE type='index' AND sql=$1",
                params!(super::background_job_waiter_indexes::CONSUMER_INDEX),
            )
            .await?;
        Ok(matches!(rows.as_slice(), [row] if row.count == 1))
    }

    /// The waiter consumer index standalone SQLite adds as v165. An index
    /// changes no rows and no query names it, so a voter that has not
    /// installed it reads the same results, only more slowly.
    async fn install_waiter_consumer_index(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_waiter_consumer_index().await? {
            return Ok(());
        }
        // An index of the same name with other text is replaced in the same
        // transaction.
        let drop = format!(
            "DROP INDEX IF EXISTS {}",
            super::background_job_waiter_indexes::CONSUMER_INDEX_NAME
        );
        let statements = [
            drop.as_str(),
            super::background_job_waiter_indexes::CONSUMER_INDEX,
        ]
        .into_iter()
        .map(|sql| validate_sql(sql).map(|()| (sql.to_owned(), params!())))
        .collect::<Result<Vec<_>, _>>()?;
        admit_schema_migration(admission)?;
        let installed = self.schema_migration_transaction(statements).await;
        if self.has_waiter_consumer_index().await? {
            return Ok(());
        }
        installed?;
        Err(StoreError::Migration(
            "waiter consumer index install did not settle".into(),
        ))
    }

    async fn install_dv_m7_attempt_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dv_m7_attempt_schema().await? {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction([(super::dv_m7_attempts::SCHEMA, params!())])
            .await;
        if self.has_dv_m7_attempt_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "M7 candidate attempt schema install did not settle".into(),
        ))
    }

    async fn has_dv_m7_supersession_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: verify committed supersession custody before accepting the migration as installed.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_m7_supersession_schema",
                super::dv_m7_attempts::SUPERSESSION_SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::dv_m7_attempts::has_supersession_schema(&shape)
    }

    async fn install_dv_m7_supersession_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dv_m7_supersession_schema().await? {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction([(super::dv_m7_attempts::SUPERSESSION_SCHEMA, params!())])
            .await;
        if self.has_dv_m7_supersession_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "M7 rate supersession schema install did not settle".into(),
        ))
    }

    async fn has_dv_m7_outcome_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: verify the committed outcome table and triggers before admitting title writes.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_m7_outcome_schema",
                super::dv_m7_outcomes::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::dv_m7_outcomes::has_schema(&shape)
    }

    /// Each title generation's M7 outcome: an additive extension whose
    /// triggers fire on the title-job and F+ tables installed before it.
    async fn install_dv_m7_outcome_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dv_m7_outcome_schema().await? {
            return Ok(());
        }
        let statements = super::dv_m7_outcomes::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.has_dv_m7_outcome_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "M7 title outcome schema install did not settle".into(),
        ))
    }

    async fn has_dv_active_area_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: verify the committed outcome table and file trigger before levels publications write it.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_active_area_schema",
                super::dv_active_area::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::dv_active_area::has_schema(&shape)
    }

    /// Each Dolby Vision title's Level 5 active-area outcome: an additive
    /// table and its file-delete trigger.
    async fn install_dv_active_area_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dv_active_area_schema().await? {
            return Ok(());
        }
        let statements = super::dv_active_area::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.has_dv_active_area_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "DV active-area schema install did not settle".into(),
        ))
    }

    async fn has_sharing_limits(&self) -> Result<bool, StoreError> {
        // authority: verify the committed tables before admitting policy writes.
        let rows = self
            .client()
            .query_consistent_map::<RemoteShapeRow, _>(
                "sharing_limits_schema",
                super::sharing::limits::SHAPE_SQL,
                params!(),
            )
            .await?;
        super::sharing::limits::has_schema(&rows.into_iter().map(|row| row.sql).collect::<Vec<_>>())
    }

    async fn install_sharing_limits(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_sharing_limits().await? {
            return Ok(());
        }
        let statements = super::hiqlite_library_channels::split_schema_statements(
            super::sharing::limits::SCHEMA,
        )
        .into_iter()
        .map(|s| (s, params!()))
        .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.has_sharing_limits().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "shared playback limits install did not settle".into(),
        ))
    }

    async fn has_dv_lost_conversions_schema(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: verify the committed record table and its delete triggers before any deletion relies on them.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dv_lost_conversions_schema",
                super::dv_lost_conversions::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        super::dv_lost_conversions::has_schema(&shape)
    }

    /// The record that a deletion leaves of an unfinished Dolby Vision
    /// conversion: an additive table and its delete triggers. Every replica
    /// runs the triggers, whichever node asked for the deletion.
    async fn install_dv_lost_conversions_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.has_dv_lost_conversions_schema().await? {
            return Ok(());
        }
        let statements = super::dv_lost_conversions::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.has_dv_lost_conversions_schema().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "lost DV conversion schema install did not settle".into(),
        ))
    }

    async fn custody_retention_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed trigger shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "custody_retention_schema_version",
                super::custody_retention::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::custody_retention::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "custody_retention_schema_version",
                    super::custody_retention::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "custody retention schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    /// Retention that keeps a charged custody's owner job: the enqueue and
    /// upkeep triggers replaced under their own names. Older nodes neither read
    /// the marker nor verify these triggers; they run the replaced ones.
    async fn install_custody_retention_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.custody_retention_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::custody_retention::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.custody_retention_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "custody retention schema install did not settle".into(),
        ))
    }

    async fn fragment_publication_installed(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            // authority: committed trigger shape fences fragment publication before node startup is admitted.
            .query_consistent_map::<RemoteShapeRow, _>(
                "fragment_publication_installed",
                super::fragment_publication::SHAPE_SQL,
                params!(),
            )
            .await?;
        match rows.as_slice() {
            [row] => super::fragment_publication::installed(&row.sql),
            _ => Err(StoreError::Migration(
                "fragment publication trigger missing".into(),
            )),
        }
    }

    async fn install_fragment_publication_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.fragment_publication_installed().await? {
            return Ok(());
        }
        let statements = super::fragment_publication::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.fragment_publication_installed().await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "fragment publication trigger replacement did not settle".into(),
        ))
    }

    /// Watch signals (`watch_signal.rs`): the marker and outbox columns, the
    /// per-user, per-show counter, the claim and purge indexes and the
    /// triggers, as one versioned object set.
    async fn install_watch_signal_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        /// A node that keeps meeting a newer set says so once.
        static NEWER_LOGGED: AtomicBool = AtomicBool::new(false);
        self.install_object_set(
            "watch_signal_schema_installed",
            &super::watch_signal::SET,
            &NEWER_LOGGED,
            admission,
        )
        .await
    }

    /// Binge plans (`binge.rs`): the outbox's plan and consent columns, the
    /// plan-show mirror, members, invitations, skips, holder refs and the
    /// user-delete trigger, as one versioned object set.
    async fn install_binge_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        /// A node that keeps meeting a newer set says so once.
        static NEWER_LOGGED: AtomicBool = AtomicBool::new(false);
        self.install_object_set(
            "binge_schema_installed",
            &super::binge::SET,
            &NEWER_LOGGED,
            admission,
        )
        .await
    }

    /// One versioned object set (`object_set.rs`): its columns are added when
    /// missing; each object is compared with its current text and created,
    /// or dropped and created again, so a later release can change a trigger
    /// body. Idempotent: a node that lost the race reads the committed shape
    /// again and installs what is left.
    async fn install_object_set(
        &self,
        method: &'static str,
        set: &'static super::object_set::ObjectSet,
        newer_logged: &'static AtomicBool,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        async fn present(
            method: &'static str,
            store: &HiqliteAuthStore,
            set: &super::object_set::ObjectSet,
        ) -> Result<Vec<String>, StoreError> {
            Ok(store
                .client()
                // authority: the committed shape decides which columns are added.
                .query_consistent_map::<super::jellyfin_watch::ColumnRow, _>(
                    method,
                    set.column_present_sql,
                    params!(),
                )
                .await?
                .into_iter()
                .map(|row| row.name)
                .collect())
        }
        /// `None` when a newer release installed a newer object set.
        async fn object_plan(
            method: &'static str,
            store: &HiqliteAuthStore,
            set: &super::object_set::ObjectSet,
            newer_logged: &AtomicBool,
        ) -> Result<Option<Vec<String>>, StoreError> {
            let shapes = store
                .client()
                // authority: the committed object text decides what is created or replaced.
                .query_consistent_map::<RemoteShapeRow, _>(method, set.shape_sql, params!())
                .await?
                .into_iter()
                .map(|row| (row.name, row.sql))
                .collect::<Vec<_>>();
            let version = if shapes.iter().any(|(name, _)| name == set.marker_name) {
                store
                    .client()
                    // authority: the committed object-set version decides whether this binary may replace it.
                    .query_consistent_map::<CountRow, _>(method, set.version_sql, params!())
                    .await?
                    .first()
                    .map_or(0, |row| row.count)
            } else {
                0
            };
            let plan = set.plan(&shapes, version)?;
            if plan.is_none() && !newer_logged.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    set = set.label,
                    installed = version,
                    supported = set.version,
                    "a newer release installed this object set; leaving it as it is"
                );
            }
            Ok(plan)
        }
        fn settle(
            result: Result<Vec<Result<usize, hiqlite::Error>>, StoreError>,
        ) -> Result<(), StoreError> {
            result.and_then(|rows| {
                rows.into_iter()
                    .collect::<Result<Vec<_>, _>>()
                    .map(|_| ())
                    .map_err(database_error)
            })
        }
        admit_schema_migration(admission)?;
        let columns = present(method, self, set).await?;
        let missing = set
            .columns
            .iter()
            .filter(|(table, column, _)| !columns.contains(&format!("{table}.{column}")))
            .collect::<Vec<_>>();
        let plan = object_plan(method, self, set, newer_logged)
            .await?
            .unwrap_or_default();
        if missing.is_empty() && plan.is_empty() {
            return Ok(());
        }
        // The guard goes first: a newer set installed since the version was
        // read fails the whole transaction, and the re-read below then finds
        // it and leaves it alone.
        let mut statements: Vec<(Cow<'static, str>, hiqlite::Params)> = set
            .guard
            .iter()
            .copied()
            .chain(missing.iter().map(|(_, _, sql)| *sql))
            .map(|sql| (Cow::Borrowed(sql), params!()))
            .collect();
        if let Some((column, backfill)) = set.backfill {
            if missing.iter().any(|(_, missing, _)| *missing == column) {
                statements.push((Cow::Borrowed(backfill), params!()));
            }
        }
        statements.extend(plan.into_iter().map(|sql| (Cow::Owned(sql), params!())));
        admit_schema_migration(admission)?;
        let result = settle(self.schema_migration_transaction(statements).await);
        if result.is_ok() || present(method, self, set).await?.len() != set.columns.len() {
            return result;
        }
        // Another node won the race for the columns, or installed a newer
        // set (the guard refused this plan; the re-read returns `None`, says
        // so once and keeps running): finish the objects if any are left.
        let plan = object_plan(method, self, set, newer_logged)
            .await?
            .unwrap_or_default();
        if plan.is_empty() {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        settle(
            self.schema_migration_transaction(
                set.guard
                    .iter()
                    .map(|sql| (*sql).to_owned())
                    .chain(plan)
                    .map(|sql| (sql, params!())),
            )
            .await,
        )
    }

    /// `items.offloaded_at` and the triggers that clear it when a file
    /// attaches. A column cannot be `IF NOT EXISTS`, so presence is read
    /// first; a racing node's duplicate `ADD COLUMN` fails and is settled by
    /// reading again. Older nodes name the columns they select and never see
    /// it.
    async fn install_offloaded_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        async fn column_present(store: &HiqliteAuthStore) -> Result<bool, StoreError> {
            let rows = store
                .client()
                // authority: the committed shape decides whether the column is added.
                .query_consistent_map::<CountRow, _>(
                    "offloaded_column_present",
                    super::offload::COLUMN_PRESENT_SQL,
                    params!(),
                )
                .await?;
            Ok(rows.first().is_some_and(|row| row.count == 1))
        }
        admit_schema_migration(admission)?;
        let mut statements: Vec<(&'static str, hiqlite::Params)> = Vec::new();
        if !column_present(self).await? {
            statements.push((super::offload::COLUMN_SQL, params!()));
        }
        statements.extend(super::offload::TRIGGER_SQL.map(|sql| (sql, params!())));
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if column_present(self).await? {
            // The triggers are idempotent; run them again if the transaction
            // that lost a race for the column did not carry them.
            if result.is_err() {
                let triggers = super::offload::TRIGGER_SQL.map(|sql| (sql, params!()));
                self.schema_migration_transaction(triggers).await?;
            }
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "offloaded schema install did not settle".into(),
        ))
    }

    async fn storage_domain_pending_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed trigger shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "storage_domain_pending_schema_version",
                super::storage_domain_pending::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::storage_domain_pending::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "storage_domain_pending_schema_version",
                    super::storage_domain_pending::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "storage domain pending schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    /// New binaries alone read this adjunct marker; older mapping commands remain valid.
    async fn install_storage_domain_pending_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.storage_domain_pending_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::storage_domain_pending::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.storage_domain_pending_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "storage domain pending schema install did not settle".into(),
        ))
    }

    async fn source_leases_catalogue(&self) -> Result<Vec<(String, String)>, StoreError> {
        let rows = self
            .client()
            // authority: the committed lease catalogue decides expand and contract.
            .query_consistent_map::<RemoteShapeRow, _>(
                "source_leases_schema_version",
                super::source_leases::shape_sql(),
                params!(),
            )
            .await?;
        Ok(rows.into_iter().map(|r| (r.name, r.sql)).collect())
    }

    async fn source_leases_catalogue_version(&self) -> Result<Option<i64>, StoreError> {
        super::source_leases::version(&self.source_leases_catalogue().await?)
    }

    async fn source_leases_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let Some(version) = self.source_leases_catalogue_version().await? else {
            return Ok(None);
        };
        let rows = self
            .client()
            // authority: pair the marker with the observed catalogue or its exact successor.
            .query_consistent_map::<CountRow, _>(
                "source_leases_schema_version",
                "SELECT version AS count FROM source_lease_schema WHERE singleton=1",
                params!(),
            )
            .await?;
        match rows.as_slice() {
            [row] if row.count == version => Ok(Some(version)),
            [row] if version == 2 && row.count == 3 => {
                if self.source_leases_catalogue_version().await? == Some(3) {
                    Ok(Some(3))
                } else {
                    Err(StoreError::Migration(
                        "source lease schema marker does not match catalogue".into(),
                    ))
                }
            }
            _ => Err(StoreError::Migration(
                "source lease schema marker does not match catalogue".into(),
            )),
        }
    }

    pub(super) async fn source_service_uses_family_commands(&self) -> Result<bool, StoreError> {
        // Expanded leases still use legacy custody refresh and offline
        // readmission on the old bus. The contract can only move forward,
        // and the legacy route remains valid if another voter contracts
        // after this handle checks.
        self.source_service_dispatch
            .get_or_try_init(|| async {
                self.source_leases_schema_version()
                    .await
                    .map(|generation| generation == Some(3))
            })
            .await
            .copied()
    }

    async fn install_source_lease_ai_authority(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::source_leases;
        let mut installed = self.source_leases_catalogue().await?;
        loop {
            if source_leases::ai_authority_installed(&installed)? {
                return Ok(());
            }
            let (generation, migration) = match source_leases::version(&installed)? {
                Some(2) => (2_i64, source_leases::EXPANDED_AI_AUTHORITY_MIGRATION),
                Some(3) => (3_i64, source_leases::AI_AUTHORITY_MIGRATION),
                _ => {
                    return Err(StoreError::Migration(
                        "source leases are absent before AI authority installation".into(),
                    ));
                }
            };
            let catalogue = source_leases::shape_sql();
            let predecessor = serde_json::to_string(&installed).expect("schema pairs serialize");
            // Guard the entire observed layout and marker. In particular, a
            // concurrent contract cannot leave expanded-only triggers behind.
            let mut statements = vec![(
                format!("SELECT CASE WHEN (SELECT json_group_array(json_array(name,sql)) FROM ({catalogue}))=$1 AND (SELECT version FROM source_lease_schema WHERE singleton=1)=$2 THEN 1 ELSE json('source lease AI authority raced') END"),
                params!(predecessor, generation),
            )];
            statements.extend(
                source_leases::statements(migration)
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let attempt = self.schema_migration_transaction(statements).await;
            installed = self.source_leases_catalogue().await?;
            if source_leases::ai_authority_installed(&installed)? {
                return Ok(());
            }
            // The only generation change allowed here is v2 -> v3. The
            // contracted predecessor can be offered once on the next pass.
            if generation == 2 && source_leases::version(&installed)? == Some(3) {
                continue;
            }
            attempt?;
            return Err(StoreError::Migration(
                "source lease AI authority installation did not settle".into(),
            ));
        }
    }

    /// Per-job required resources: replace only the required-resources view,
    /// after the AI authority, on whichever lease generation is installed.
    async fn install_source_lease_job_resources(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::source_leases;
        let mut installed = self.source_leases_catalogue().await?;
        loop {
            if source_leases::job_resources_installed(&installed)? {
                return Ok(());
            }
            let generation = match source_leases::version(&installed)? {
                Some(generation @ (2 | 3))
                    if source_leases::ai_authority_installed(&installed)? =>
                {
                    generation
                }
                _ => {
                    return Err(StoreError::Migration(
                        "source lease AI authority is absent before per-job resources".into(),
                    ));
                }
            };
            let catalogue = source_leases::shape_sql();
            let predecessor = serde_json::to_string(&installed).expect("schema pairs serialize");
            let mut statements = vec![(
                format!("SELECT CASE WHEN (SELECT json_group_array(json_array(name,sql)) FROM ({catalogue}))=$1 AND (SELECT version FROM source_lease_schema WHERE singleton=1)=$2 THEN 1 ELSE json('source lease per-job resources raced') END"),
                params!(predecessor, generation),
            )];
            statements.extend(
                source_leases::statements(source_leases::JOB_RESOURCES_MIGRATION)
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let attempt = self.schema_migration_transaction(statements).await;
            installed = self.source_leases_catalogue().await?;
            if source_leases::job_resources_installed(&installed)? {
                return Ok(());
            }
            // As for the AI authority: a concurrent contract may move v2 to v3
            // once; offer the contracted predecessor on the next pass.
            if generation == 2 && source_leases::version(&installed)? == Some(3) {
                continue;
            }
            attempt?;
            return Err(StoreError::Migration(
                "source lease per-job resources installation did not settle".into(),
            ));
        }
    }

    /// Source leases, installed last. The expand runs on the first start of a
    /// lease-aware binary; v1 objects stay so a node still on the old binary
    /// keeps serving playback. The contract drops them on the first start
    /// after every active node has heartbeated the lease capability, normally
    /// the next deploy; until then it is refused and the expanded store runs.
    /// A new cluster (`fresh`) contracts at once.
    async fn install_source_leases_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
        fresh: bool,
    ) -> Result<(), StoreError> {
        static WAITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        admit_schema_migration(admission)?;
        let mut version = self.source_leases_schema_version().await?;
        if version.is_none() {
            let mut statements = vec![("SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name GLOB 'source_lease*') THEN 1 ELSE json('source lease expand raced') END".to_owned(), params!())];
            statements.extend(
                super::source_leases::statements(super::source_leases::EXPAND)
                    .into_iter()
                    .map(|sql| (sql, params!())),
            );
            admit_schema_migration(admission)?;
            let attempt = self.schema_migration_transaction(statements).await;
            version = self.source_leases_schema_version().await?;
            if version.is_none() {
                attempt?;
                return Err(StoreError::Migration(
                    "source lease expand did not settle".into(),
                ));
            }
        }
        self.install_source_lease_ai_authority(admission).await?;
        self.install_source_lease_job_resources(admission).await?;
        if version == Some(3) {
            return Ok(());
        }
        let ready = if fresh {
            "1".to_owned()
        } else {
            crate::cluster::membership::source_leases_ready_predicate()
        };
        let mut statements = vec![(format!("SELECT CASE WHEN {ready} THEN 1 ELSE json('source lease contract waits for every node') END"), params!())];
        statements.extend(
            super::source_leases::statements(super::source_leases::CONTRACT)
                .into_iter()
                .map(|sql| (sql, params!())),
        );
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if self.source_leases_schema_version().await? == Some(3) {
            tracing::info!("source lease contract applied: v1 source-owner objects dropped");
            return Ok(());
        }
        // The expanded store is complete on its own; the contract retries on
        // the next start.
        if !WAITING.swap(true, std::sync::atomic::Ordering::Relaxed) {
            match attempt {
                Ok(_) => tracing::info!(
                    "source lease contract waits for every node to run a lease-aware binary"
                ),
                Err(error) => {
                    tracing::info!(%error, "source lease contract waits for every node to run a lease-aware binary")
                }
            }
        }
        Ok(())
    }

    async fn library_annotations_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed annotations shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "library_annotations_schema_version",
                super::library_annotations_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::library_annotations_schema::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "library_annotations_schema_version",
                    super::library_annotations_schema::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "library annotations schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_library_annotations_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.library_annotations_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::library_annotations_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.library_annotations_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "library annotations schema install did not settle".into(),
        ))
    }

    pub(crate) async fn install_adaptive_playback_authority(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        // The source catalogue depends on the attempt schema, which becomes
        // installable only after the owning membership initializer.
        self.install_adaptive_attempt_schema(admission).await?;
        self.install_adaptive_source_scope(admission).await?;
        self.install_adaptive_trial_domain(admission).await?;
        self.install_dvr_capture_custody(admission).await
    }

    pub(crate) async fn install_adaptive_attempt_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::adaptive_resource_attempts::{
            schema, AdaptiveResourceAttemptStore, AttemptSchemaReadiness,
        };
        admit_schema_migration(admission)?;
        // Bootstrap/import runs before the owning membership initializer.
        // Leave this optional adjunct absent/unchanged until that owner has
        // installed its exact outage protocol. Never transiently install the
        // standalone shape into a replicated authority. Startup invokes this
        // again under its original activation admission after membership.
        let membership = self
            .client()
            // authority: require the current membership outage guard before installing the adjunct.
            .query_consistent_map::<CountRow, _>(
                "install_adaptive_attempt_schema",
                format!(
                    "SELECT CASE WHEN ({}) THEN 1 ELSE 0 END AS count",
                    crate::cluster::membership::adaptive_outage_schema_guard()
                ),
                params!(),
            )
            .await?;
        if !matches!(membership.as_slice(), [row] if row.count == 1) {
            return Ok(());
        }
        let versions = self
            .client()
            // authority: choose the committed schema before reading optional attempt objects.
            .query_consistent_map::<CountRow, _>(
                "install_adaptive_attempt_schema",
                "SELECT schema_version AS count FROM cluster_meta WHERE singleton=1",
                params!(),
            )
            .await?;
        let layout = match versions.as_slice() {
            [row] if row.count == 81 => schema::Layout::Legacy,
            [row] if row.count == 82 => schema::Layout::Principal,
            _ => return Ok(()),
        };
        let rows = self
            .client()
            // authority: compare the complete committed attempt object shape.
            .query_consistent_map::<RemoteShapeRow, _>(
                "install_adaptive_attempt_schema",
                schema::CATALOG_SQL,
                params!(),
            )
            .await?;
        if !rows.is_empty() {
            let actual = rows
                .into_iter()
                .map(|row| (row.name, row.sql))
                .collect::<Vec<_>>();
            // Admit only the two exact known predecessors. Legacy-to-close
            // and close-to-outage upgrades remain ONE serialized transaction.
            let mut upgrade = if schema::verify_legacy_shape(&actual, layout) {
                schema::close_upgrade_statements(layout)
            } else if schema::verify_shape(&actual, layout) {
                Vec::new()
            } else {
                return Ok(());
            };
            upgrade.extend(schema::outage_upgrade_statements(layout));
            {
                let statements = upgrade
                    .into_iter()
                    .map(|sql| (sql, params!()))
                    .collect::<Vec<_>>();
                admit_schema_migration(admission)?;
                let attempted = self.schema_migration_transaction(statements).await;
                if self.adaptive_attempt_schema().await? == AttemptSchemaReadiness::Ready {
                    return Ok(());
                }
                attempted?;
                return Err(StoreError::Migration(
                    "adaptive outage upgrade did not settle".into(),
                ));
            }
        }
        let mut statements = vec![(
            format!(
                "INSERT INTO sharing_source_dispatch_guard SELECT 1,0 WHERE NOT(({}) AND ({}) AND ({}))",
                schema::absent_guard(),
                schema::session_shape_guard(layout),
                crate::cluster::membership::adaptive_outage_schema_guard()
            ),
            params!(),
        )];
        statements.extend(
            schema::objects_for(layout, schema::OutageFence::Replicated)
                .into_iter()
                .map(|(_, sql)| (sql, params!())),
        );
        statements.push((format!(
            "INSERT INTO media_resource_schema(singleton,version,layout,revision) VALUES(1,1,'{}',1)",layout.tag()
        ),params!()));
        admit_schema_migration(admission)?;
        let attempted = self.schema_migration_transaction(statements).await;
        // Exact authoritative settlement, including uncertain/concurrent install.
        if self.adaptive_attempt_schema().await? == AttemptSchemaReadiness::Ready {
            return Ok(());
        }
        attempted?;
        Err(StoreError::Migration(
            "adaptive attempt installation did not settle".into(),
        ))
    }

    async fn install_adaptive_source_scope(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::adaptive_resource_attempts::{
            source_scope, AdaptiveResourceAttemptStore, AttemptSchemaReadiness,
        };
        if self.adaptive_attempt_schema().await? != AttemptSchemaReadiness::Ready {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let read = || async {
            self.client()
                // authority: settle source-scope installation against the committed catalogue.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "install_adaptive_source_scope",
                    source_scope::CATALOG_SQL,
                    params!(),
                )
                .await
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| (row.name, row.sql))
                        .collect::<Vec<_>>()
                })
        };
        let rows = read().await?;
        if source_scope::catalog_is_exact(&rows) {
            return Ok(());
        }
        if !rows.is_empty() {
            return Err(StoreError::Migration(
                "adaptive source authority catalogue is partial or incompatible".into(),
            ));
        }
        let statements = source_scope::objects()
            .into_iter()
            .map(|(_, sql)| (sql, params!()));
        let attempted = self.schema_migration_transaction(statements).await;
        if source_scope::catalog_is_exact(&read().await?) {
            return Ok(());
        }
        attempted?;
        Err(StoreError::Migration(
            "adaptive source authority installation did not settle".into(),
        ))
    }

    async fn read_enhancement_admin_priority_schema(
        &self,
        consistent: bool,
    ) -> Result<bool, StoreError> {
        use super::background_jobs::ENHANCEMENT_ADMIN_PRIORITY_CATALOG;
        let rows = if consistent {
            self.client()
                // authority: the committed catalogue fences the additive migration.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "enhancement_admin_priority_schema",
                    ENHANCEMENT_ADMIN_PRIORITY_CATALOG,
                    params!(),
                )
                .await?
        } else {
            self.client()
                .query_map::<RemoteShapeRow, _>(
                    "enhancement_admin_priority_schema",
                    ENHANCEMENT_ADMIN_PRIORITY_CATALOG,
                    params!(),
                )
                .await?
        };
        match rows.as_slice() {
            [] => Ok(false),
            [row] if row.sql == super::background_jobs::ENHANCEMENT_ADMIN_PRIORITY_SCHEMA => {
                // Cache the shape when the same read path used by the poll sees it.
                if !consistent {
                    self.enhancement_admin_priority_schema
                        .store(true, Ordering::Release);
                }
                Ok(true)
            }
            _ => Err(StoreError::Migration(
                "enhancement admin priority table is incompatible".into(),
            )),
        }
    }

    pub(super) async fn enhancement_admin_priority_available(&self) -> Result<bool, StoreError> {
        if self
            .enhancement_admin_priority_schema
            .load(Ordering::Acquire)
        {
            return Ok(true);
        }
        // Learners do not run DDL. Keep the existing job view and dispatcher
        // usable until a voter installs the table and the learner sees it.
        self.read_enhancement_admin_priority_schema(false).await
    }

    async fn install_enhancement_admin_priority_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.read_enhancement_admin_priority_schema(true).await? {
            return Ok(());
        }
        admit_schema_migration(admission)?;
        let result = self
            .schema_migration_transaction(vec![(
                super::background_jobs::ENHANCEMENT_ADMIN_PRIORITY_SCHEMA,
                params!(),
            )])
            .await;
        if self.read_enhancement_admin_priority_schema(true).await? {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "enhancement admin priority installation did not settle".into(),
        ))
    }

    async fn install_adaptive_trial_domain(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::adaptive_resource_attempts::trial_domain;
        // Capture admission also reads the sidecar when adaptive attempts are
        // unavailable. The sidecar's DDL is independent of the attempt schema.
        admit_schema_migration(admission)?;
        let read = || async {
            self.client()
                // authority: settle trial-domain installation against the committed catalogue.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "install_adaptive_trial_domain",
                    trial_domain::CATALOG_SQL,
                    params!(),
                )
                .await
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| (row.name, row.sql))
                        .collect::<Vec<_>>()
                })
        };
        let rows = read().await?;
        if trial_domain::catalog_is_exact(&rows) {
            return Ok(());
        }
        if !rows.is_empty() {
            return Err(StoreError::Migration(
                "adaptive trial domain catalogue is partial or incompatible".into(),
            ));
        }
        let statements = trial_domain::objects().map(|(_, sql)| (sql.to_owned(), params!()));
        let attempted = self.schema_migration_transaction(statements).await;
        if trial_domain::catalog_is_exact(&read().await?) {
            return Ok(());
        }
        attempted?;
        Err(StoreError::Migration(
            "adaptive trial domain installation did not settle".into(),
        ))
    }

    async fn install_dvr_capture_custody(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::adaptive_resource_attempts::dvr_capture_custody;
        // The canonical Live TV ledger and the adaptive trial sidecar are
        // installed first. Journal seeding and grant triggers commit together.
        admit_schema_migration(admission)?;
        let read = || async {
            self.client()
                // authority: settle DVR custody installation against the committed catalogue.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "install_dvr_capture_custody",
                    dvr_capture_custody::CATALOG_SQL,
                    params!(),
                )
                .await
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| (row.name, row.sql))
                        .collect::<Vec<_>>()
                })
        };
        let rows = read().await?;
        if dvr_capture_custody::catalog_is_exact(&rows) {
            return Ok(());
        }
        if !rows.is_empty() {
            return Err(StoreError::Migration(
                "DVR capture custody catalogue is partial or incompatible".into(),
            ));
        }
        let statements = dvr_capture_custody::install_statements().map(|sql| (sql, params!()));
        let attempted = self.schema_migration_transaction(statements).await;
        if dvr_capture_custody::catalog_is_exact(&read().await?) {
            return Ok(());
        }
        attempted?;
        Err(StoreError::Migration(
            "DVR capture custody installation did not settle".into(),
        ))
    }

    async fn install_encoded_output_publications(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::encoded_output_publications as publications;
        admit_schema_migration(admission)?;
        let read = || async {
            self.client()
                // authority: settle publication-record installation against the committed catalogue.
                .query_consistent_map::<RemoteShapeRow, _>(
                    "install_encoded_output_publications",
                    publications::CATALOG_SQL,
                    params!(),
                )
                .await
                .map(|rows| {
                    rows.into_iter()
                        .map(|row| (row.name, row.sql))
                        .collect::<Vec<_>>()
                })
        };
        let rows = read().await?;
        if publications::catalog_is_exact(&rows) {
            return Ok(());
        }
        if !rows.is_empty() {
            return Err(StoreError::Migration(
                "encoded output publication catalogue is partial or incompatible".into(),
            ));
        }
        let statements = publications::objects()
            .into_iter()
            .map(|(_, sql)| (sql, params!()));
        let attempted = self.schema_migration_transaction(statements).await;
        if publications::catalog_is_exact(&read().await?) {
            return Ok(());
        }
        attempted?;
        Err(StoreError::Migration(
            "encoded output publication installation did not settle".into(),
        ))
    }

    async fn install_resource_settings_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        use super::resource_settings_schema as schema;
        admit_schema_migration(admission)?;
        let rows = self
            .client()
            // authority: read the committed settings object shape before replicated DDL.
            .query_consistent_map::<RemoteShapeRow, _>(
                "install_resource_settings_schema",
                schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|row| (row.name, row.sql))
            .collect::<Vec<_>>();
        match schema::verify_shape(&shape) {
            Ok(true) => return Ok(()),
            Err(error) => {
                tracing::warn!(%error,"preserving unknown resource settings installation; legacy playback remains available");
                return Ok(());
            }
            Ok(false) => {}
        }
        let mut statements = schema::OBJECTS
            .iter()
            .map(|(_, sql)| (*sql, params!()))
            .collect::<Vec<_>>();
        statements.push((schema::CLEAR_UNVERSIONED, params!()));
        statements.push((schema::INSERT_MARKER, params!()));
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        // Consistent settlement handles concurrent installers/unknown commit.
        if self.resource_capacity_snapshot().await?.is_some() {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "resource settings installation did not settle".into(),
        ))
    }

    async fn library_curation_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: committed curation shape fences extension migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "library_curation_schema_version",
                super::library_curation_schema::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        let version = super::library_curation_schema::version(&shape)?;
        if version == Some(1) {
            let rows = self
                .client()
                // authority: admission must observe the committed marker paired with the shape.
                .query_consistent_map::<CountRow, _>(
                    "library_curation_schema_version",
                    super::library_curation_schema::MARKER_SQL,
                    params!(),
                )
                .await?;
            if !matches!(rows.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "library curation schema marker missing".into(),
                ));
            }
        }
        Ok(version)
    }

    async fn install_library_curation_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        if self.library_curation_schema_version().await? == Some(1) {
            return Ok(());
        }
        let statements = super::library_curation_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!()))
            .collect::<Vec<_>>();
        admit_schema_migration(admission)?;
        let result = self.schema_migration_transaction(statements).await;
        if self.library_curation_schema_version().await? == Some(1) {
            return Ok(());
        }
        result?;
        Err(StoreError::Migration(
            "library curation schema install did not settle".into(),
        ))
    }

    async fn invitation_schema_version(&self) -> Result<Option<i64>, StoreError> {
        let rows = self
            .client()
            // authority: installed schema shape and marker fence adjunct migration and admission.
            .query_consistent_map::<RemoteShapeRow, _>(
                "invitation_schema_version",
                super::invitations::SHAPE_SQL,
                params!(),
            )
            .await?;
        let shape = rows
            .into_iter()
            .map(|r| (r.name, r.sql))
            .collect::<Vec<_>>();
        if shape.is_empty() {
            return Ok(None);
        }
        let version = if super::invitations::verify_shape(&shape).is_ok() {
            4
        } else if super::invitations::verify_schema_shape(&shape, super::invitations::SCHEMA_V3)
            .is_ok()
        {
            3
        } else if super::invitations::verify_schema_shape(&shape, super::invitations::SCHEMA_V2)
            .is_ok()
        {
            2
        } else {
            super::invitations::verify_schema_shape(&shape, super::invitations::SCHEMA_V1)?;
            1
        };
        let rows = self
            .client()
            // authority: installed schema shape and marker fence adjunct migration and admission.
            .query_consistent_map::<CountRow, _>(
                "invitation_schema_version",
                "SELECT count(*) AS count FROM invitation_schema WHERE singleton=1 AND version=$1",
                params!(version),
            )
            .await?;
        if !matches!(rows.as_slice(),[r] if r.count==1) {
            return Err(StoreError::Migration(
                "incompatible Cinema invitation version".into(),
            ));
        }
        Ok(Some(version))
    }

    #[cfg(feature = "hiqlite-contract-tests")]
    pub async fn validation_install_invitation_schema(
        &self,
        denied: bool,
    ) -> Result<(), StoreError> {
        let admission = || {
            if denied {
                Err(StoreError::Migration("fixture denied migration".into()))
            } else {
                Ok(())
            }
        };
        self.install_invitation_schema(Some(&admission)).await
    }

    async fn install_invitation_schema(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        admit_schema_migration(admission)?;
        let version = self.invitation_schema_version().await?;
        if version == Some(4) {
            return Ok(());
        }
        let mut statements = if let Some(old_version) = version {
            super::invitations::migration_statements(old_version)
                .into_iter()
                .map(|s| (s, params!()))
                .collect::<Vec<_>>()
        } else {
            super::invitations::objects()
                .iter()
                .map(|(_, sql)| (sql.to_string(), params!()))
                .collect::<Vec<_>>()
        };
        if version.is_none() {
            statements.push((
                "INSERT INTO invitation_schema VALUES(1,4)".into(),
                params!(),
            ));
        }
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        // Consistent settlement handles concurrent installs and unknown commit:
        // absence/partial shape can never be called successfully installed.
        if self.invitation_schema_version().await? == Some(4) {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "Cinema invitation schema install did not settle".into(),
        ))
    }

    /// Additive custody migration is separate from the frozen Source rebuild.
    /// Frozen Source layout71 is independently checked at activation82.
    /// Historical private ordinal71 is refused before this migration runs.
    async fn migrate_sharing_ingress_custody(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        if self.custody_migration_settled().await? {
            return Ok(());
        }
        let previous = SHARING_SCHEMA_VERSION;
        let guard = "NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sharing_ingress_custody')";
        let now = self.now()?;
        // Guard failure must abort, rather than silently mark a partial shape.
        let assertion = format!(
            "INSERT INTO cluster_meta(singleton) SELECT NULL WHERE NOT (({guard}) AND EXISTS(SELECT 1 FROM cluster_meta WHERE singleton=1 AND schema_version=$1))"
        );
        let shape = super::sharing_ingress_custody::schema_guard();
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(vec![
            (assertion, params!(previous)),
            (super::sharing_ingress_custody::declaration().to_owned(), params!()),
            ("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton=1 AND schema_version=$3".into(), params!(SHARING_INGRESS_SCHEMA_VERSION, now, previous)),
            (format!("INSERT INTO cluster_meta(singleton) SELECT NULL WHERE NOT ({shape})"),params!()),
        ]).await;
        self.settle_migration_attempt(previous, attempt).await?;
        if !self.custody_migration_settled().await? {
            return Err(StoreError::Migration(
                "custody migration did not commit its exact target".into(),
            ));
        }
        Ok(())
    }

    async fn custody_migration_settled(&self) -> Result<bool, StoreError> {
        let sql = format!("SELECT schema_version,protocol_min,protocol_max,NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sharing_ingress_custody') AS absent,CASE WHEN ({}) THEN 1 ELSE 0 END AS exact FROM cluster_meta WHERE singleton=1", super::sharing_ingress_custody::schema_guard());
        let rows = self
            .client()
            // authority: marker, protocol and exact custody shape must share one settlement snapshot.
            .query_consistent_map::<CustodyMigrationSnapshot, _>(
                "custody_migration_settled",
                sql,
                params!(),
            )
            .await?;
        let [snapshot] = rows.as_slice() else {
            return Err(StoreError::Migration(
                "missing unique custody migration snapshot".into(),
            ));
        };
        custody_snapshot_settled(snapshot)
    }

    async fn committed_schema_version_unchecked(&self) -> Result<i64, StoreError> {
        // authority: committed cluster marker selects the permitted migration lineage.
        let rows=self.client().query_consistent_map::<CompatibilityRow,_>("committed_schema_version_unchecked", 
            "SELECT schema_version,protocol_min,protocol_max FROM cluster_meta WHERE singleton=1",params!()).await?;
        match rows.as_slice() {
            [row] => Ok(row.schema_version),
            _ => Err(StoreError::Migration(
                "missing cluster schema marker".into(),
            )),
        }
    }

    // Isolate each new migration state machine from the large version dispatcher.
    async fn bridge_private_lineage(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        self.bridge_private_lineage_inner(admission, false).await
    }

    async fn read_lineage_snapshot(&self) -> Result<LineageSnapshot, StoreError> {
        use super::schema_lineage::{self, SchemaObject};
        // Metadata and schema must come from one SQLite statement snapshot.
        let sql = format!(
            "SELECT schema_version,protocol_min,protocol_max,({}) AS fingerprint FROM cluster_meta WHERE singleton=1",
            schema_lineage::FINGERPRINT_QUERY,
        );
        let mut rows = self
            .client()
            // authority: the bridge decides from the committed marker and schema, never a lagging replica's.
            .query_consistent_map::<LineageReadRow, _>("read_lineage_snapshot", sql, params!())
            .await?;
        if rows.len() != 1 {
            return Err(StoreError::Migration(format!(
                "expected one cluster lineage marker, found {}",
                rows.len()
            )));
        }
        let row = rows.remove(0);
        let objects = serde_json::from_str::<Vec<[String; 3]>>(&row.fingerprint)
            .map_err(|error| {
                StoreError::Migration(format!("invalid lineage fingerprint: {error}"))
            })?
            .into_iter()
            .map(|[kind, name, sql]| SchemaObject { kind, name, sql })
            .collect();
        Ok(LineageSnapshot {
            compatibility: row.compatibility,
            objects,
            fingerprint: row.fingerprint,
        })
    }

    async fn bridge_private_lineage_inner(
        &self,
        admission: SchemaMigrationAdmission<'_>,
        fail_before_stamp: bool,
    ) -> Result<(), StoreError> {
        use super::schema_lineage::{self, Backend};
        let snapshot = self.read_lineage_snapshot().await?;
        let rows = [snapshot.compatibility];
        // Keep the existing protocol/range refusal before any bridge write.
        schema_migration_action(&rows, ClusterCompatibility::CURRENT)?;
        let marker = rows
            .first()
            .ok_or_else(|| StoreError::Migration("missing cluster lineage marker".to_owned()))?
            .schema_version;
        if marker < ANALYSIS_RESULT_LOOKUP_SCHEMA_VERSION {
            return Ok(());
        }
        let objects = snapshot.objects;
        let Some(plan) = schema_lineage::bridge_plan(Backend::Hiqlite, marker, &objects)? else {
            return Ok(());
        };
        let before = snapshot.fingerprint;
        let expected = schema_lineage::expected_fingerprint(Backend::Hiqlite, &objects, &plan)?;
        let guard = format!(
            "SELECT CASE WHEN (SELECT COUNT(*) FROM cluster_meta WHERE singleton=1 AND schema_version=$1 AND protocol_min=$2 AND protocol_max=$3)=1 AND ({})=$4 THEN 1 ELSE json('lineage marker/schema CAS mismatch') END",
            schema_lineage::FINGERPRINT_QUERY
        );
        let post = format!(
            "SELECT CASE WHEN ({})=$1 AND (SELECT COUNT(*) FROM pragma_foreign_key_check)=0 THEN 1 ELSE json('lineage post-schema/integrity mismatch') END",
            schema_lineage::FINGERPRINT_QUERY
        );
        let mut statements = vec![(
            guard,
            params!(marker, rows[0].protocol_min, rows[0].protocol_max, before),
        )];
        statements.extend(plan.iter().cloned().map(|sql| (sql, params!())));
        statements.push((post, params!(expected.clone())));
        if fail_before_stamp {
            statements.push((
                "SELECT json('validation-only lineage rollback')".to_owned(),
                params!(),
            ));
        }
        // The bridge builds the canonical union, which ends at main's v73
        // (`schema_lineage::bridge_plan`'s `canonical_end`); ordinary steps
        // after it (the Jellyfin v74–v77, then quality cancellation v78 and
        // the continuous ledger v79) then run from that marker through the
        // dispatcher. Stamping the binary's current version here would skip
        // them.
        statements.push(("UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(), params!(BRIDGED_LINEAGE_SCHEMA_VERSION, self.now()?, marker)));
        // Every query is a single prepared statement. The vendored writer
        // executes sequentially within ONE transaction and rolls back on any
        // preparation/execution failure, including either read-only CAS guard.
        // There is no partially committed bridge or private-marker rewind.
        admit_schema_migration(admission)?;
        let attempt = self
            .client()
            .txn("bridge_private_lineage_inner", statements)
            .await;
        let failure = match attempt {
            Ok(results) => results
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .err()
                .map(database_error),
            Err(error) => Some(error),
        };
        let Some(failure) = failure else {
            return Ok(());
        };
        // Preserve the original transaction failure if the reread or proof fails.
        if let Ok(current) = self.read_lineage_snapshot().await {
            if current.confirms_bridge(&rows[0], &expected, &objects, &plan) {
                return Ok(());
            }
        }
        Err(failure)
    }

    #[cfg(feature = "hiqlite-contract-tests")]
    #[doc(hidden)]
    pub async fn validation_coherent_lineage_snapshot(&self) -> Result<(i64, String), StoreError> {
        use super::schema_lineage::{self, Backend};
        let snapshot = self.read_lineage_snapshot().await?;
        schema_migration_action(
            std::slice::from_ref(&snapshot.compatibility),
            ClusterCompatibility::CURRENT,
        )?;
        schema_lineage::bridge_plan(
            Backend::Hiqlite,
            snapshot.compatibility.schema_version,
            &snapshot.objects,
        )?;
        Ok((snapshot.compatibility.schema_version, snapshot.fingerprint))
    }

    #[cfg(feature = "hiqlite-contract-tests")]
    #[doc(hidden)]
    pub async fn validation_lineage_bridge_rollback(&self) -> Result<(), StoreError> {
        self.bridge_private_lineage_inner(None, true).await
    }

    #[cfg(feature = "hiqlite-contract-tests")]
    #[doc(hidden)]
    pub async fn validation_lineage_union_fingerprint(&self) -> Result<String, StoreError> {
        let objects = self
            .client()
            // authority: contract validation fingerprints the committed schema, not replica lag.
            .query_consistent_map::<super::schema_lineage::SchemaObject, _>(
                "validation_lineage_union_fingerprint",
                super::schema_lineage::OBJECT_QUERY,
                params!(),
            )
            .await?;
        super::schema_lineage::validation_completed_union_fingerprint(
            super::schema_lineage::Backend::Hiqlite,
            &objects,
        )
    }

    /// Source-derived synthetic shape; never represents a captured database.
    #[cfg(feature = "hiqlite-contract-tests")]
    #[doc(hidden)]
    pub async fn validation_set_schema_lineage(
        &self,
        marker: i64,
        private: bool,
        fresh_encoded_omission: bool,
    ) -> Result<(), StoreError> {
        if !(66..=69).contains(&marker) || (fresh_encoded_omission && (!private || marker != 69)) {
            return Err(StoreError::Migration(
                "invalid synthetic Hiqlite lineage".to_owned(),
            ));
        }
        let main = if private { 0 } else { marker - 65 };
        let effort = if private { marker - 65 } else { 0 };
        // Bootstrap includes the later subtitle column. Check its metadata
        // and absence of values in the same transaction as the marker.
        let mut sql = vec![
            "INSERT INTO cluster_meta(singleton,schema_version,protocol_min,protocol_max,migrated_at)
             SELECT 0,0,0,0,0 WHERE NOT EXISTS (
                 SELECT 1 FROM pragma_table_xinfo('offline_packages')
                 WHERE name='subtitle_cache_identity' AND type='TEXT'
                   AND \"notnull\"=0 AND dflt_value IS NULL AND pk=0 AND hidden=0
             ) OR EXISTS (
                 SELECT 1 FROM offline_packages WHERE subtitle_cache_identity IS NOT NULL
             )"
            .to_owned(),
            "ALTER TABLE offline_packages DROP COLUMN subtitle_cache_identity".to_owned(),
        ];
        if main < 1 {
            sql.push("DROP INDEX analysis_requests_result_target_force".to_owned());
        }
        if main < 2 {
            sql.push("DROP INDEX background_jobs_file_source".to_owned());
        }
        if main < 4 {
            for trigger in [
                "playback_settings_insert",
                "playback_settings_update",
                "playback_settings_delete",
            ] {
                sql.push(format!("DROP TRIGGER {trigger}"));
            }
            sql.push("DROP TABLE playback_input_generation".to_owned());
            // The D3t planning-key triggers sit over the generation table.
            for object in [
                "DROP TRIGGER IF EXISTS playback_input_keys_r1_insert",
                "DROP TRIGGER IF EXISTS playback_input_keys_r1_update",
                "DROP TRIGGER IF EXISTS playback_input_keys_r1_delete",
                "DROP TABLE IF EXISTS playback_input_keys_schema",
            ] {
                sql.push(object.to_owned());
            }
        }
        if main < 3 {
            sql.push("DROP TRIGGER dv_queue_admission_settings_ai".to_owned());
            sql.push("ALTER TABLE dv_conversions DROP COLUMN requested_manually".to_owned());
            sql.push(super::dv_conversion::DV_QUEUE_ADMISSION_MIGRATION_TRIGGER.to_owned());
        }
        if effort < 1 {
            sql.push("ALTER TABLE offline_packages DROP COLUMN audio_recipe".to_owned());
        }
        if effort < 3 {
            sql.push("DROP TABLE candidate_recovery".to_owned());
        }
        if effort < 2 {
            sql.push("DROP TRIGGER background_job_copy_output_target".to_owned());
            sql.push("DROP TRIGGER background_job_publish_copy_output_command".to_owned());
        }
        if effort < 4 || fresh_encoded_omission {
            sql.push("DROP TRIGGER background_job_encoded_output_target".to_owned());
        }
        sql.push("DROP TRIGGER background_job_source_changed".to_owned());
        sql.push("DROP TRIGGER background_job_source_deleted".to_owned());
        let guards = if effort >= 4 && !fresh_encoded_omission {
            super::background_jobs::ENCODED_OUTPUT_SCHEMA
        } else if effort >= 2 {
            super::background_jobs::COPY_OUTPUT_SCHEMA
        } else {
            super::background_jobs::SCHEMA
        };
        for name in [
            "background_job_source_changed",
            "background_job_source_deleted",
        ] {
            let statement = guards
                .split("-- next statement\n")
                .find(|statement| {
                    statement.contains(&format!(
                        "CREATE TRIGGER {}{name}",
                        if guards == super::background_jobs::SCHEMA {
                            "IF NOT EXISTS "
                        } else {
                            ""
                        }
                    ))
                })
                .ok_or_else(|| {
                    StoreError::Migration("missing synthetic guard source".to_owned())
                })?;
            sql.push(statement.to_owned());
        }
        let mut statements: Vec<_> = sql.into_iter().map(|sql| (sql, params!())).collect();
        // The same marker write as the migration chain, so the store layer
        // keeps exactly one shape of `cluster_meta` write.
        statements.push((
            "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1"
                .to_owned(),
            params!(marker, self.now()?),
        ));
        self.client()
            .txn("validation_set_schema_lineage", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(())
    }

    async fn migrate_playback_inputs(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        admit_schema_migration(admission)?;
        for result in self
            .client()
            .batch("migrate_playback_inputs", super::PLAYBACK_INPUT_SCHEMA)
            .await?
        {
            result.map_err(database_error)?;
        }
        admit_schema_migration(admission)?;
        let attempt = self.client().txn("migrate_playback_inputs", vec![(
                        "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 WHERE singleton = 1 AND schema_version = $3".to_owned(),
                        params!(PLAYBACK_INPUT_SCHEMA_VERSION, now, PLAYBACK_INPUT_SCHEMA_MIGRATION_SOURCE),
                    )]).await;
        self.settle_migration_attempt(PLAYBACK_INPUT_SCHEMA_MIGRATION_SOURCE, attempt)
            .await?;
        Ok(())
    }

    /// A second voter can observe the same predecessor before the first
    /// migration transaction commits. Additive DDL is not uniformly
    /// idempotent (`ALTER TABLE ADD COLUMN` in particular), so the losing
    /// coordinator may receive a statement error even though the cluster is
    /// now current. Treat an error as commit/concurrency-unknown, reread the
    /// replicated marker consistently, and suppress it only when another
    /// transaction durably advanced beyond the exact predecessor we tried.
    /// Whether `media_playback_pointers` already carries `desired_revision`.
    ///
    /// A fresh install declares the column in the table; an upgrade adds it.
    /// Both are correct and both are reachable from the same marker, so the
    /// migration asks rather than assumes.
    async fn pointer_desired_revision_column_present(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            .query_consistent_map::<CountRow, _>(
                "pointer_desired_revision_column_present",
                "SELECT COUNT(*) AS count FROM pragma_table_info('media_playback_pointers') \
                 WHERE name = 'desired_revision'",
                params!(),
            )
            .await?;
        Ok(rows.first().is_some_and(|row| row.count > 0))
    }

    /// Whether `media_sessions` already carries `drain_deadline_ms`.
    ///
    /// A fresh install declares the column in the table; an upgrade adds it.
    /// Both are correct and both are reachable from the same marker, so the
    /// migration asks rather than assumes.
    async fn drain_deadline_column_present(&self) -> Result<bool, StoreError> {
        let rows = self
            .client()
            .query_consistent_map::<CountRow, _>(
                "drain_deadline_column_present",
                "SELECT COUNT(*) AS count FROM pragma_table_info('media_sessions') \
                 WHERE name = 'drain_deadline_ms'",
                params!(),
            )
            .await?;
        Ok(rows.first().is_some_and(|row| row.count > 0))
    }

    /// One additive schema step, in main's step shape: the source guard, the
    /// step's DDL and the marker advance from exactly `source` to `target`
    /// commit in a single Raft transaction, or none of them does. `schema`
    /// holds `;`-terminated statements, one per line ending.
    async fn migrate_additive_schema_step(
        &self,
        admission: SchemaMigrationAdmission<'_>,
        schema: &'static str,
        source: i64,
        target: i64,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        let mut statements: Vec<(String, hiqlite::Params)> =
            vec![(SCHEMA_STEP_SOURCE_GUARD.to_owned(), params!(source))];
        statements.extend(
            schema
                .split_inclusive(";\n")
                .map(str::trim)
                .filter(|sql| !sql.is_empty())
                .map(|sql| (sql.to_owned(), params!())),
        );
        statements.push((
            "UPDATE cluster_meta SET schema_version = $1, migrated_at = $2 \
             WHERE singleton = 1 AND schema_version = $3"
                .to_owned(),
            params!(target, now, source),
        ));
        admit_schema_migration(admission)?;
        let attempt = self
            .client()
            .txn("migrate_additive_schema_step", statements)
            .await;
        self.settle_migration_attempt(source, attempt).await
    }

    /// Erased for the same reason as `schema_migration_transaction`: every
    /// migration branch settles its own attempt, and an unoptimized build kept
    /// each branch's concrete settlement future in `migrate_schema`'s frame.
    fn settle_migration_attempt(
        &self,
        predecessor: i64,
        attempt: Result<Vec<Result<usize, hiqlite::Error>>, StoreError>,
    ) -> SchemaMigrationStep<'_> {
        Box::pin(self.settle_migration_attempt_unerased(predecessor, attempt))
    }

    async fn settle_migration_attempt_unerased(
        &self,
        predecessor: i64,
        attempt: Result<Vec<Result<usize, hiqlite::Error>>, StoreError>,
    ) -> Result<(), StoreError> {
        let failure = match attempt {
            Ok(results) => results
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .err()
                .map(database_error),
            Err(error) => Some(error),
        };
        let Some(failure) = failure else {
            return Ok(());
        };
        let sql = "SELECT schema_version, protocol_min, protocol_max \
                   FROM cluster_meta WHERE singleton = 1";
        let rows = self
            .client()
            .query_consistent_map::<CompatibilityRow, _>("settle_migration_attempt", sql, params!())
            .await?;
        let version = rows
            .first()
            .filter(|_| rows.len() == 1)
            .map(|row| row.schema_version)
            .ok_or_else(|| {
                StoreError::Migration(
                    "cluster compatibility marker disappeared during migration".to_owned(),
                )
            })?;
        if version != predecessor {
            tracing::info!(
                predecessor,
                version,
                "another voter completed the replicated schema migration"
            );
            Ok(())
        } else {
            Err(StoreError::Migration(format!(
                "cluster schema migration from v{predecessor} failed: {failure}"
            )))
        }
    }

    /// Run the compatibility guard through a remote client *before* starting
    /// this process's raft voter. A rejected process therefore cannot migrate
    /// state, vote, or become leader.
    pub async fn preflight_voter(
        remote: &Client,
        supported: ClusterCompatibility,
    ) -> Result<(), StoreError> {
        Self::preflight_role(remote, supported, false).await
    }

    /// The same guard, plus the one extra thing a learner has to prove: that
    /// the cluster has actually activated the protocol that admits one.
    ///
    /// The compatibility rule alone cannot catch this. A binary implementing
    /// `4..=5` covers an unactivated `4..=4` cluster perfectly well, so a
    /// learner would sail through the voter preflight and be refused later, by
    /// the coordinator, after this process had already decided it was joining.
    pub async fn preflight_role(
        remote: &Client,
        supported: ClusterCompatibility,
        learner: bool,
    ) -> Result<(), StoreError> {
        let sql = "SELECT schema_version, protocol_min, protocol_max \
                   FROM cluster_meta WHERE singleton = 1";
        validate_sql(sql)?;
        let meta =
            timeout_store(remote.query_consistent_map::<CompatibilityRow, _>(sql, params!()))
                .await?;
        let active = meta
            .first()
            .filter(|_| meta.len() == 1)
            .map(|row| (row.protocol_min, row.protocol_max));
        verify_compatibility_rows(meta, supported)?;
        Self::verify_source_schema_version(remote).await?;
        if learner {
            let (active_min, active_max) = active.ok_or_else(|| {
                StoreError::Migration("cluster compatibility marker is missing".to_owned())
            })?;
            if !(active_min..=active_max).contains(&AUTH_LEARNER_PROTOCOL) {
                // Not a migration failure: nothing is being migrated and
                // nothing is broken. The cluster has simply not activated the
                // protocol that admits a learner, and prefixing this with
                // "schema migration failed" sent operators to the wrong place.
                return Err(StoreError::JoinRefused(format!(
                    "learner_protocol_inactive: this join token admits this node as a learner, \
                     but the cluster's active protocol range is {active_min}..={active_max} and \
                     does not include protocol {AUTH_LEARNER_PROTOCOL}; activate the learner \
                     protocol on the cluster first, then retry this join"
                )));
            }
        }
        Ok(())
    }

    pub async fn verify_compatibility(
        &self,
        supported: ClusterCompatibility,
    ) -> Result<(), StoreError> {
        let sql = "SELECT schema_version, protocol_min, protocol_max \
                   FROM cluster_meta WHERE singleton = 1";
        let meta = self
            .client()
            .query_consistent_map::<CompatibilityRow, _>("verify_compatibility", sql, params!())
            .await?;
        verify_compatibility_rows(meta, supported)?;
        Self::verify_source_schema_version(self.client().inner()).await
    }

    /// The supported maximum is not evidence that the nonrolling Source
    /// factory ran. Activation files must record this actual committed value.
    pub(crate) async fn committed_schema_version(&self) -> Result<i64, StoreError> {
        Self::committed_schema_version_for_client(self.client().inner()).await
    }
    pub(crate) async fn committed_schema_version_for_client(
        client: &Client,
    ) -> Result<i64, StoreError> {
        // authority: actual committed marker fences Source installation evidence.
        let rows=client.query_consistent_map::<CompatibilityRow,_>(
            "SELECT schema_version,protocol_min,protocol_max FROM cluster_meta WHERE singleton=1",params!()).await.map_err(database_error)?;
        verify_compatibility_rows(rows.clone(), ClusterCompatibility::CURRENT)?;
        Ok(rows[0].schema_version)
    }

    async fn verify_source_schema_version(client: &Client) -> Result<(), StoreError> {
        // authority: committed marker selects exact mandatory Source or custody shape validation.
        let rows=client.query_consistent_map::<CompatibilityRow,_>(
            "SELECT schema_version,protocol_min,protocol_max FROM cluster_meta WHERE singleton=1",params!()).await.map_err(database_error)?;
        if matches!(rows.as_slice(),[row] if row.schema_version == super::sharing_source_schema::SOURCE_SCHEMA_VERSION)
        {
            let guard = super::sharing_source_schema::installed_guard();
            let shape = client
                // authority: verify exact installed objects before granting schema authority.
                .query_consistent_map::<CountRow, _>(
                    format!("SELECT CASE WHEN {guard} THEN 1 ELSE 0 END AS count"),
                    params!(),
                )
                .await
                .map_err(database_error)?;
            if !matches!(shape.as_slice(),[row] if row.count==1) {
                return Err(StoreError::Migration(
                    "Source schema marker requires the complete exact installed layout".to_owned(),
                ));
            }
        }
        if matches!(rows.as_slice(), [row] if row.schema_version == AUTH_SCHEMA_BASELINE_VERSION) {
            let guard = super::sharing_ingress_custody::schema_guard();
            let shape = client
                // authority: verify exact installed objects before granting schema authority.
                .query_consistent_map::<CountRow, _>(
                    format!("SELECT CASE WHEN {guard} THEN 1 ELSE 0 END AS count"),
                    params!(),
                )
                .await
                .map_err(database_error)?;
            if !matches!(shape.as_slice(), [row] if row.count == 1) {
                return Err(StoreError::Migration(
                    "custody baseline marker requires its complete exact adjunct".into(),
                ));
            }
        }
        Ok(())
    }

    /// Hash ordered local state for the separate-process replica-equality gate.
    /// This is deliberately not a consistent leader read: the check needs to
    /// observe each voter's own applied SQLite state. Only the digest leaves
    /// this process; password and credential hashes never enter test logs.
    pub async fn local_dump_digest(&self) -> Result<String, StoreError> {
        let dump = self.local_auth_dump().await?;
        let bytes = serde_json::to_vec(&dump).map_err(database_error)?;
        Ok(hex::encode(Sha256::digest(bytes)))
    }

    /// Full validation payload used only by the separate-process gate. The
    /// controller independently hashes it and checks known fields so replica
    /// equality cannot certify a broken digest implementation.
    pub async fn validation_local_dump(&self) -> Result<String, StoreError> {
        serde_json::to_string(&self.local_auth_dump().await?).map_err(database_error)
    }

    /// Clear mutable application rows between backend-neutral contract cases.
    ///
    /// This is deliberately outside [`Store`](super::Store): production code
    /// must never gain a generic "erase the cluster" operation. The contract
    /// harness keeps the three voter processes alive and serializes calls to
    /// this validation-only helper so every scenario still starts empty.
    #[doc(hidden)]
    pub async fn validation_reset_contract_state(&self) -> Result<(), StoreError> {
        #[cfg(feature = "hiqlite-contract-tests")]
        async fn observe_reset_stage<T>(
            stage: &str,
            operation: impl Future<Output = Result<T, StoreError>>,
        ) -> Result<T, StoreError> {
            let started = Instant::now();
            let result = operation.await;
            if result.is_err() {
                // Libtest includes this diagnostic with the original test failure.
                eprintln!(
                    "replicated fixture reset failed: stage={stage} elapsed_ms={}",
                    started.elapsed().as_millis(),
                );
            }
            result
        }

        let clear_telemetry = self.telemetry.clear();
        #[cfg(feature = "hiqlite-contract-tests")]
        let clear_telemetry = observe_reset_stage("clear_local_telemetry", clear_telemetry);
        clear_telemetry.await?;
        let mut statements = Vec::new();
        #[cfg(feature = "hiqlite-contract-tests")]
        {
            use super::adaptive_resource_attempts::{schema, transactions::Backend, validation};
            let absent = schema::absent_guard();
            let state = observe_reset_stage(
                "adaptive_schema_absence_check",
                self.attempt_read(format!("SELECT json_quote({absent}) AS payload")),
            )
            .await?;
            let reset = match state.as_slice() {
                // The membership harness can bootstrap without this optional schema.
                // Recheck absence in the same transaction as the ordinary reset.
                [value] if value == "1" => vec![format!(
                    "INSERT INTO sharing_source_dispatch_guard SELECT 1,0 WHERE NOT({absent})"
                )],
                [value] if value == "0" => validation::reset_statements_for(
                    observe_reset_stage("adaptive_layout_lookup", self.attempt_layout()).await?,
                    self.attempt_outage_fence(),
                ),
                _ => {
                    return Err(StoreError::Migration(
                        "ambiguous adaptive reset schema".into(),
                    ))
                }
            };
            statements.extend(reset.into_iter().map(|sql| (sql, params!())));
        }
        statements.extend(vec![
            ("DELETE FROM delegation_grants".to_owned(), params!()),
            ("DELETE FROM delegation_codes".to_owned(), params!()),
            ("DELETE FROM delegation_clients".to_owned(), params!()),
            ("DELETE FROM background_job_commands".to_owned(), params!()),
            ("DELETE FROM background_predictions".to_owned(), params!()),
            ("DELETE FROM background_embeddings".to_owned(), params!()),
            (
                "DELETE FROM background_artifact_repairs".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_transcode_artifacts".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_artwork_locations".to_owned(),
                params!(),
            ),
            ("DELETE FROM background_job_legacy".to_owned(), params!()),
            ("DELETE FROM background_job_migration".to_owned(), params!()),
            (
                "DELETE FROM background_fragment_targets".to_owned(),
                params!(),
            ),
            // Keep row-delete hooks enabled for the library receipt watch.
            (
                "DELETE FROM background_job_waiters WHERE 1".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_job_reservations".to_owned(),
                params!(),
            ),
            ("DELETE FROM background_job_attempts".to_owned(), params!()),
            (
                "DELETE FROM background_job_domain_leases".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_library_requests".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_storage_domains".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_storage_domain_pending".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM background_provider_budgets".to_owned(),
                params!(),
            ),
            ("DELETE FROM background_jobs".to_owned(), params!()),
            (
                "DELETE FROM analysis_lifecycle_counters".to_owned(),
                params!(),
            ),
            ("DELETE FROM analysis_requests".to_owned(), params!()),
            (
                "DELETE FROM cluster_fragment_index_heads".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM cluster_fragment_index_locations".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM cluster_fragment_index_artifacts".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM cluster_fragment_index_jobs".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM cluster_fragment_index_sources".to_owned(),
                params!(),
            ),
            ("DELETE FROM media_playback_pointers".to_owned(), params!()),
            (
                "DELETE FROM media_session_preparations".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM media_session_terminal_acks".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM quality_cancellation_receipts".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM quality_preparation_owners".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM continuous_quality_ledgers".to_owned(),
                params!(),
            ),
            // `WHERE true`: SQLite's truncate shortcut for an unqualified
            // DELETE skips the update hook that moves the applied mark.
            (
                "DELETE FROM media_sessions WHERE true".to_owned(),
                params!(),
            ),
            ("DELETE FROM media_session_requests".to_owned(), params!()),
            ("DELETE FROM job_leases".to_owned(), params!()),
            ("DELETE FROM pretranscode_jobs".to_owned(), params!()),
            (
                "DELETE FROM offline_source_probes WHERE true".to_owned(),
                params!(),
            ),
            ("DELETE FROM offline_lease_guards".to_owned(), params!()),
            ("DELETE FROM offline_package_leases".to_owned(), params!()),
            (
                "DELETE FROM offline_packages WHERE true".to_owned(),
                params!(),
            ),
            ("DELETE FROM cache_consumer_pins".to_owned(), params!()),
            ("DELETE FROM cache_storage_members".to_owned(), params!()),
            (
                "DELETE FROM transcode_cache_locations".to_owned(),
                params!(),
            ),
            ("DELETE FROM transcode_cache_recipes".to_owned(), params!()),
            ("DELETE FROM watched_outbox".to_owned(), params!()),
            ("DELETE FROM watched_seq".to_owned(), params!()),
            ("DELETE FROM binge_plan_show".to_owned(), params!()),
            ("DELETE FROM binge_member".to_owned(), params!()),
            ("DELETE FROM binge_join_queued".to_owned(), params!()),
            ("DELETE FROM binge_start_intent".to_owned(), params!()),
            ("DELETE FROM binge_invitation".to_owned(), params!()),
            ("DELETE FROM binge_skip".to_owned(), params!()),
            ("DELETE FROM binge_holder_ref".to_owned(), params!()),
            ("DELETE FROM binge_holder_sent".to_owned(), params!()),
            ("DELETE FROM device_sign_in_nearby".to_owned(), params!()),
            ("DELETE FROM device_sign_ins".to_owned(), params!()),
            ("DELETE FROM trakt_auth".to_owned(), params!()),
            ("DELETE FROM watch_state".to_owned(), params!()),
            ("DELETE FROM reading_state".to_owned(), params!()),
            (
                "DELETE FROM library_annotations_lists".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM library_curation_item_tags".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM library_curation_rejections".to_owned(),
                params!(),
            ),
            ("DELETE FROM library_curation_rows".to_owned(), params!()),
            ("DELETE FROM library_curation_home".to_owned(), params!()),
            ("DELETE FROM library_curation_grants".to_owned(), params!()),
            ("DELETE FROM library_curation_tags".to_owned(), params!()),
            (
                "DELETE FROM library_annotations_ratings".to_owned(),
                params!(),
            ),
            (
                "DELETE FROM library_annotations_rating_fetches".to_owned(),
                params!(),
            ),
            ("DELETE FROM scan_reconcile_items".to_owned(), params!()),
            ("DELETE FROM scan_reconcile_guards".to_owned(), params!()),
            ("DELETE FROM library_roots".to_owned(), params!()),
            ("DELETE FROM files WHERE true".to_owned(), params!()),
            // `dvr_recordings` keeps its row when its requester is deleted
            // (ON DELETE SET NULL), so a users-delete does not reach it.
            ("DELETE FROM live_tv_resource_records".to_owned(), params!()),
            // Keep recorder deletions visible to the applied census watch.
            (
                "DELETE FROM dvr_recordings WHERE true".to_owned(),
                params!(),
            ),
            ("DELETE FROM items".to_owned(), params!()),
            ("DELETE FROM sharing_delivery_grants".into(), params!()),
            ("DELETE FROM sharing_relay_upstream".into(), params!()),
            ("DELETE FROM sharing_watch".into(), params!()),
            (
                "DELETE FROM sharing_assignments WHERE true".into(),
                params!(),
            ),
            ("DELETE FROM sharing_viewers WHERE true".into(), params!()),
            ("DELETE FROM sharing_import_rotations".into(), params!()),
            (
                "DELETE FROM sharing_observed_limits WHERE true".into(),
                params!(),
            ),
            (
                "DELETE FROM sharing_import_limits WHERE true".into(),
                params!(),
            ),
            (
                "DELETE FROM sharing_export_limits WHERE true".into(),
                params!(),
            ),
            ("DELETE FROM sharing_imports WHERE true".into(), params!()),
            ("DELETE FROM sharing_rotations".into(), params!()),
            (
                "DELETE FROM sharing_export_libraries WHERE true".into(),
                params!(),
            ),
            ("DELETE FROM sharing_exports WHERE true".into(), params!()),
            ("DELETE FROM sharing_invitations".into(), params!()),
            ("DELETE FROM sharing_identity WHERE true".into(), params!()),
            (
                "DELETE FROM sharing_catalogue_revisions WHERE true".into(),
                params!(),
            ),
            ("DELETE FROM sharing_endpoint_manifest".into(), params!()),
            ("DELETE FROM libraries WHERE true".to_owned(), params!()),
            // Last: the deletions above leave these.
            ("DELETE FROM dv_lost_conversions".to_owned(), params!()),
            (CREDENTIAL_MUTATION_INTENT_BEGIN_SQL.to_owned(), params!()),
            ("DELETE FROM tokens WHERE true".to_owned(), params!()),
            ("DELETE FROM api_keys".to_owned(), params!()),
            ("DELETE FROM users".to_owned(), params!()),
            // An emptied fixture is a new database, not one with deletions.
            (
                "UPDATE user_identity_r1 SET retired_through=0".to_owned(),
                params!(),
            ),
            (CREDENTIAL_MUTATION_INTENT_END_SQL.to_owned(), params!()),
            (
                "DELETE FROM settings WHERE key <> $1 \
                   AND key NOT GLOB 'internal.cluster_job_owner_removed.*'"
                    .to_owned(),
                params!(keys::INSTANCE_ID),
            ),
        ]);
        for (sql, _) in &statements {
            validate_sql(sql)?;
        }
        let transaction = self
            .client()
            .txn("validation_reset_contract_state", statements);
        #[cfg(feature = "hiqlite-contract-tests")]
        let transaction = observe_reset_stage("atomic_reset_transaction", transaction);
        transaction
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(())
    }

    /// Hash only authoritative catalogue tables from this voter. The cluster
    /// gate uses this to prove a damaged derived FTS index cannot change truth.
    pub async fn validation_local_catalog_truth_digest(&self) -> Result<String, StoreError> {
        tokio::time::timeout(
            STORE_TIMEOUT,
            super::hiqlite_catalog::local_catalog_truth_digest(self.client()),
        )
        .await
        .map_err(|_| StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()))?
    }

    async fn local_auth_dump(&self) -> Result<AuthStoreDump, StoreError> {
        for sql in [
            "SELECT singleton, schema_version, protocol_min, protocol_max, migrated_at FROM cluster_meta ORDER BY singleton",
            "SELECT key, value, updated_at FROM settings ORDER BY key",
            "SELECT id, username, password_hash, is_admin, created_at FROM users ORDER BY id",
            "SELECT token_hash, user_id, device, created_at, last_seen_at FROM tokens ORDER BY token_hash",
            "SELECT id, name, key_hash, scopes, created_at, last_used_at, disabled FROM api_keys ORDER BY id",
            "SELECT resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms FROM job_leases ORDER BY resource",
            "SELECT user_id, request_id, request_fingerprint, playback_id, state, claim_expires_at_ms, incarnation_id, owner_node_id, response_json, updated_at_ms FROM media_session_requests ORDER BY user_id, request_id",
            "SELECT user_id, request_id, incarnation_id, recipe_json, created_at_ms FROM library_channel_session_recipes ORDER BY user_id, request_id",
            "SELECT user_id, playback_id, current_incarnation_id, updated_at_ms FROM media_playback_pointers ORDER BY user_id, playback_id",
            "SELECT incarnation_id, session_id, user_id, playback_id, request_fingerprint, owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason, publication_ready_at_ms, recipe_json, response_json, produced_playable_through_ms, fetched_through_ms, media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms FROM media_sessions ORDER BY incarnation_id",
            "SELECT incarnation_id, session_id, owner_node_id, owner_epoch, client_instance_id, sequence, request_fingerprint, response_json, expires_at_ms, updated_at_ms FROM media_session_terminal_acks ORDER BY session_id",
            "SELECT receipt_key, generation, session_id, owner_node_id, owner_epoch, client_instance_id, lifetime_id, recipe_revision, accepted_sequence, state, created_at_ms, updated_at_ms FROM quality_cancellation_receipts ORDER BY receipt_key",
            "SELECT staged_incarnation_id, cancellation_key FROM quality_preparation_owners ORDER BY staged_incarnation_id",
            "SELECT generation, owner_node_id, owner_epoch, revision, attachment_id, ledger_json, updated_at_ms FROM continuous_quality_ledgers ORDER BY generation",
            "SELECT user_id, playback_id, staged_incarnation_id, expected_predecessor_incarnation_id, deadline_ms, created_at_ms, updated_at_ms FROM media_session_preparations ORDER BY user_id, playback_id",
        ] {
            validate_sql(sql)?;
        }
        Ok(AuthStoreDump {
            catalog_digest: tokio::time::timeout(
                STORE_TIMEOUT,
                super::hiqlite_catalog::local_catalog_digest(self.client()),
            )
            .await
            .map_err(|_| StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()))??,
            durable_digest: tokio::time::timeout(
                STORE_TIMEOUT,
                super::hiqlite_durable::local_durable_digest(self.client()),
            )
            .await
            .map_err(|_| StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()))??,
            cluster_meta: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT singleton, schema_version, protocol_min, protocol_max, migrated_at \
                     FROM cluster_meta ORDER BY singleton",
                    params!(),
                )
                .await?,
            settings: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT key, value, updated_at FROM settings ORDER BY key",
                    params!(),
                )
                .await?,
            users: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT id, username, password_hash, is_admin, created_at \
                     FROM users ORDER BY id",
                    params!(),
                )
                .await?,
            tokens: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT token_hash, user_id, device, created_at, last_seen_at \
                     FROM tokens ORDER BY token_hash",
                    params!(),
                )
                .await?,
            api_keys: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT id, name, key_hash, scopes, created_at, last_used_at, disabled \
                     FROM api_keys ORDER BY id",
                    params!(),
                )
                .await?,
            job_leases: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT resource, owner_node_id, fence, revision, expires_at_ms, updated_at_ms \
                     FROM job_leases ORDER BY resource",
                    params!(),
                )
                .await?,
            media_session_requests: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT user_id, request_id, request_fingerprint, playback_id, state, \
                        claim_expires_at_ms, incarnation_id, owner_node_id, response_json, \
                        updated_at_ms \
                   FROM media_session_requests ORDER BY user_id, request_id",
                    params!(),
                )
                .await?,
            library_channel_session_recipes: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT user_id, request_id, incarnation_id, recipe_json, created_at_ms \
                   FROM library_channel_session_recipes ORDER BY user_id, request_id",
                    params!(),
                )
                .await?,
            media_playback_pointers: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT user_id, playback_id, current_incarnation_id, updated_at_ms \
                   FROM media_playback_pointers ORDER BY user_id, playback_id",
                    params!(),
                )
                .await?,
            media_sessions: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT incarnation_id, session_id, user_id, playback_id, request_fingerprint, \
                        owner_node_id, owner_epoch, lease_expires_at_ms, state, terminal_reason, \
                        publication_ready_at_ms, recipe_json, response_json, \
                        produced_playable_through_ms, fetched_through_ms, \
                        media_origin_ms, media_sequence, discontinuity_sequence, updated_at_ms \
                   FROM media_sessions ORDER BY incarnation_id",
                    params!(),
                )
                .await?,
            continuous_quality_ledgers: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT generation, owner_node_id, owner_epoch, revision, attachment_id, \
                        ledger_json, updated_at_ms \
                   FROM continuous_quality_ledgers ORDER BY generation",
                    params!(),
                )
                .await?,
            quality_preparation_owners: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT staged_incarnation_id, cancellation_key \
                   FROM quality_preparation_owners ORDER BY staged_incarnation_id",
                    params!(),
                )
                .await?,
            quality_cancellation_receipts: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT receipt_key, generation, session_id, owner_node_id, owner_epoch, \
                        client_instance_id, lifetime_id, recipe_revision, accepted_sequence, \
                        state, created_at_ms, updated_at_ms \
                   FROM quality_cancellation_receipts ORDER BY receipt_key",
                    params!(),
                )
                .await?,
            media_session_terminal_acks: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT incarnation_id, session_id, owner_node_id, owner_epoch, \
                        client_instance_id, sequence, request_fingerprint, response_json, \
                        expires_at_ms, updated_at_ms \
                   FROM media_session_terminal_acks ORDER BY session_id",
                    params!(),
                )
                .await?,
            media_session_preparations: self
                .client()
                .query_map("local_auth_dump", 
                    "SELECT user_id, playback_id, staged_incarnation_id, \
                        expected_predecessor_incarnation_id, deadline_ms, \
                        created_at_ms, updated_at_ms \
                   FROM media_session_preparations ORDER BY user_id, playback_id",
                    params!(),
                )
                .await?,
        })
    }

    fn with_clock(client: Client, clock: Arc<dyn Clock>, telemetry: NodeLocalTelemetry) -> Self {
        Self {
            client: TimedClient::new(client),
            clock,
            telemetry,
            activity_refreshes: Arc::new(ActivityRefreshGate::default()),
            cache_touches: Arc::new(ReplaceableWriteGate::default()),
            watch_fences: Arc::new(super::watch_fence::WatchWriteFences::default()),
            media_session_projection: Arc::new(std::sync::atomic::AtomicU8::new(0)),
            enhancement_admin_priority_schema: Arc::new(AtomicBool::new(false)),
            source_service_dispatch: Arc::new(tokio::sync::OnceCell::new()),
            adaptive_attempt_tables_seen: Arc::new(AtomicBool::new(false)),
            #[cfg(feature = "hiqlite-contract-tests")]
            insertion_seam: Default::default(),
        }
    }

    /// Record one acknowledged watch mutation: raise this process's
    /// read-your-write fence for `user_id` and, inside an HTTP request, offer
    /// the index to the response as `X-Plurx-Commit-Index`. `None` means the
    /// write committed through a leader that did not report its log position.
    pub(super) fn record_watch_write(&self, user_id: i64, log_index: Option<u64>) {
        self.watch_fences.record(user_id, log_index);
        super::record_http_watch_write(log_index);
    }

    /// The applied index a local watch read for `user_id` must reach, or
    /// `None` when only Authority may answer. See [`super::watch_fence`].
    pub(super) fn watch_read_fence(&self, user_id: i64, read_after: Option<u64>) -> Option<u64> {
        self.watch_fences
            .required_applied_index(user_id, read_after)
    }

    pub(super) async fn coalesce_cache_touch<F>(
        &self,
        key: CacheTouchKey,
        operation: F,
    ) -> Result<(), StoreError>
    where
        F: Future<Output = Result<(), StoreError>>,
    {
        self.cache_touches
            .run(key, CACHE_TOUCH_COMMIT_WINDOW, operation)
            .await
            .map(|_| ())
    }

    pub(super) fn now(&self) -> Result<i64, StoreError> {
        self.clock.now()
    }

    async fn refresh_token_activity_if_due(
        &self,
        token_hash: &str,
        observed_last_seen_at: i64,
        now: i64,
    ) -> Result<(), StoreError> {
        if !crate::auth::activity_refresh_due(Some(observed_last_seen_at), now) {
            return Ok(());
        }
        let credential = ActivityCredential::Token(token_hash.to_owned());
        self.activity_refreshes
            .run(credential, now, async {
                let rows = self
                    .client()
                    .query_consistent_map::<ActivityTimestampRow, _>(
                        "refresh_token_activity_if_due",
                        "SELECT last_seen_at AS last_activity_at \
                         FROM tokens WHERE token_hash = $1",
                        params!(token_hash),
                    )
                    .await?;
                let Some(current) = rows.into_iter().next() else {
                    return Ok(());
                };
                if crate::auth::activity_refresh_due(current.last_activity_at, now) {
                    self.execute(
                        "refresh_token_activity_if_due",
                        "UPDATE tokens SET last_seen_at = $1 \
                         WHERE token_hash = $2 AND last_seen_at < $3",
                        params!(
                            now,
                            token_hash,
                            now.saturating_sub(crate::auth::ACTIVITY_REFRESH_SECS)
                        ),
                    )
                    .await?;
                }
                Ok(())
            })
            .await
    }

    async fn refresh_api_key_activity(&self, id: i64, now: i64) -> Result<(), StoreError> {
        let credential = ActivityCredential::ApiKey(id);
        self.activity_refreshes
            .run(credential, now, async {
                let rows = self
                    .client()
                    .query_consistent_map::<ActivityTimestampRow, _>(
                        "refresh_api_key_activity",
                        "SELECT last_used_at AS last_activity_at \
                         FROM api_keys WHERE id = $1 AND disabled = 0",
                        params!(id),
                    )
                    .await?;
                let Some(current) = rows.into_iter().next() else {
                    return Ok(());
                };
                if crate::auth::activity_refresh_due(current.last_activity_at, now) {
                    self.execute(
                        "refresh_api_key_activity",
                        "UPDATE api_keys SET last_used_at = $1 \
                         WHERE id = $2 AND disabled = 0 \
                           AND (last_used_at IS NULL OR last_used_at < $3)",
                        params!(
                            now,
                            id,
                            now.saturating_sub(crate::auth::ACTIVITY_REFRESH_SECS)
                        ),
                    )
                    .await?;
                }
                Ok(())
            })
            .await
    }

    pub(super) async fn execute(
        &self,
        method: &'static str,
        sql: &'static str,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError> {
        validate_sql(sql)?;
        self.client().execute(method, sql, params).await
    }

    async fn execute_idempotent(
        &self,
        method: &'static str,
        sql: &'static str,
        params: hiqlite::Params,
    ) -> Result<usize, StoreError> {
        validate_sql(sql)?;
        self.client().execute_idempotent(method, sql, params).await
    }

    async fn user_optional<T>(
        &self,
        method: &'static str,
        sql: &'static str,
        params: hiqlite::Params,
    ) -> Result<Option<T>, StoreError>
    where
        T: for<'a, 'r> From<&'a mut Row<'r>> + Send + 'static,
    {
        validate_sql(sql)?;
        let mut rows = self
            .client()
            .query_consistent_map::<T, _>(method, sql, params)
            .await?;
        Ok(rows.pop())
    }

    async fn key_optional(
        &self,
        method: &'static str,
        sql: &'static str,
        params: hiqlite::Params,
    ) -> Result<Option<ApiKey>, StoreError> {
        validate_sql(sql)?;
        let mut rows = self
            .client()
            .query_consistent_map::<ApiKeyRow, _>(method, sql, params)
            .await?;
        Ok(rows.pop().map(Into::into))
    }
}

#[async_trait]
impl crate::store::FragmentIndexStore for HiqliteAuthStore {
    async fn fragment_index_status(
        &self,
        wanted: &[(i64, crate::segplan::SourceIdentity)],
    ) -> Result<Vec<crate::store::FragmentIndexStatus>, StoreError> {
        crate::store::fragindex::check_status_batch(wanted)?;
        crate::store::record_http_index_status_call();
        self.telemetry.fragment_index_status(wanted.to_vec()).await
    }

    async fn put_fragment_index(
        &self,
        file_id: i64,
        index: &crate::segplan::FragmentIndex,
    ) -> Result<(), StoreError> {
        let now_ms = self.clock.now()?;
        self.telemetry
            .put_fragment_index(file_id, index.clone(), now_ms)
            .await
    }

    async fn fragment_index(
        &self,
        file_id: i64,
        identity: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndex>, StoreError> {
        self.telemetry
            .fragment_index(file_id, identity.clone())
            .await
    }

    async fn validate_fragment_index_page(
        &self,
        limit: u32,
    ) -> Result<crate::store::FragmentIndexValidationBackfill, StoreError> {
        self.telemetry.validate_fragment_index_page(limit).await
    }

    async fn forget_fragment_index(&self, file_id: i64) -> Result<bool, StoreError> {
        self.telemetry.forget_fragment_index(file_id).await
    }

    async fn holds_fragment_index_for_source(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<bool, StoreError> {
        self.telemetry
            .holds_fragment_index_for_source(file_id, source_size, source_mtime)
            .await
    }

    async fn record_fragment_index_outcome(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
        refusal: crate::segplan::IndexRefusal,
        reason: &str,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError> {
        // NOT `self.clock` — that one answers in unix *seconds* (see
        // `SystemClock`, and `auth.rs`'s `ACTIVITY_REFRESH_SECS` beside it).
        // The three sidecar writers around this one have quietly passed it as
        // a `now_ms` for as long as they have existed, which is harmless while
        // every row in a table shares the scale and only orders against its
        // own siblings. It stops being harmless here: `next_attempt_at_ms` is
        // read back by the indexer and compared against `state.rs`'s
        // `clock_ms()`, which is genuine milliseconds. A thousand-fold smaller
        // deadline is always in the past, so the whole backoff this milestone
        // exists to add would be inert on every clustered voter — the one
        // deployment shape where the queue matters most. The others are worth
        // a sweep of their own; this one cannot wait for it.
        let now_ms = sidecar_unix_ms()?;
        self.telemetry
            .record_fragment_index_outcome(
                file_id,
                source.clone(),
                refusal,
                reason.to_owned(),
                now_ms,
            )
            .await
    }

    async fn record_fragment_index_typed_outcome(
        &self,
        file_id: i64,
        source: &crate::segplan::SourceIdentity,
        code: crate::content_analysis::IndexFailureCode,
        transient_allowlisted: bool,
        reason: &str,
        rows: u32,
        diagnostic: &crate::content_analysis::IndexDiagnostic,
        max_attempts: u32,
    ) -> Result<crate::segplan::FragmentIndexOutcome, StoreError> {
        let now_ms = sidecar_unix_ms()?;
        self.telemetry
            .record_fragment_index_typed_outcome(
                file_id,
                source.clone(),
                code,
                transient_allowlisted,
                reason.to_owned(),
                rows,
                diagnostic.clone(),
                now_ms,
                max_attempts,
            )
            .await
    }

    async fn fragment_index_outcome(
        &self,
        file_id: i64,
        identity: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::FragmentIndexOutcome>, StoreError> {
        self.telemetry
            .fragment_index_outcome(file_id, identity.clone())
            .await
    }

    async fn vod_row_file_ids(&self, limit: i64) -> Result<Vec<i64>, StoreError> {
        // The sidecar's own rows -- this node's, which is the whole point.
        self.telemetry.vod_row_file_ids(limit).await
    }

    async fn surviving_file_ids(&self, file_ids: &[i64]) -> Result<Vec<i64>, StoreError> {
        // The replicated side. Every node agrees on this answer, which is why
        // the sweep converges rather than each node guessing -- and why a node
        // that was down for the delete still cleans up on its next tick.
        //
        // One query per id rather than an `IN` list: the caller's window is
        // small and bounded, and building an n-placeholder statement here
        // would be the only dynamic SQL in this file.
        let mut alive = Vec::new();
        for id in file_ids {
            let rows: Vec<IdRow> = self
                .client
                .query_map(
                    "surviving_file_ids",
                    "SELECT id FROM files WHERE id = $1",
                    hiqlite::params!(*id),
                )
                .await?;
            if !rows.is_empty() {
                alive.push(*id);
            }
        }
        Ok(alive)
    }
}

#[async_trait]
impl crate::store::RenditionPlanStore for HiqliteAuthStore {
    async fn put_rendition_plan(
        &self,
        rendition_key: &str,
        file_id: i64,
        plan: &crate::segplan::SegmentPlan,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<bool, StoreError> {
        let now_ms = self.clock.now()?;
        self.telemetry
            .put_rendition_plan(
                rendition_key.to_owned(),
                file_id,
                plan.clone(),
                source.clone(),
                now_ms,
            )
            .await
    }

    async fn rendition_plan(
        &self,
        rendition_key: &str,
        source: &crate::segplan::SourceIdentity,
    ) -> Result<Option<crate::segplan::SegmentPlan>, StoreError> {
        self.telemetry
            .rendition_plan(rendition_key.to_owned(), source.clone())
            .await
    }

    async fn forget_rendition_plan(&self, rendition_key: &str) -> Result<bool, StoreError> {
        self.telemetry
            .forget_rendition_plan(rendition_key.to_owned())
            .await
    }

    async fn forget_rendition_plans(&self, file_id: i64) -> Result<usize, StoreError> {
        self.telemetry.forget_rendition_plans(file_id).await
    }
}

#[async_trait]
impl PlaybackTelemetryStore for HiqliteAuthStore {
    async fn record_playback_event(&self, event: &PlaybackEvent) -> Result<i64, StoreError> {
        self.telemetry.record(event.clone()).await
    }

    async fn record_playback_batch(
        &self,
        events: &[PlaybackEvent],
        observations: &[NetworkPriorObservation],
    ) -> Result<u64, StoreError> {
        self.telemetry
            .record_batch_with_priors(events.to_vec(), observations.to_vec())
            .await
    }

    async fn prune_playback_events(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError> {
        self.telemetry.prune(before_ms, limit).await
    }

    async fn playback_events(
        &self,
        query: &PlaybackEventQuery,
    ) -> Result<Vec<PlaybackEvent>, StoreError> {
        self.telemetry.events(query.clone()).await
    }
}

#[async_trait]
impl NetworkPriorStore for HiqliteAuthStore {
    async fn observe_candidate_link(
        &self,
        value: &crate::domain::CandidateLinkObservation,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        self.telemetry
            .observe_candidate_link(value.clone(), now_ms)
            .await
    }
    async fn candidate_link_prior(
        &self,
        binding: &crate::domain::CandidateLinkBinding,
    ) -> Result<Option<crate::domain::CandidateLinkPrior>, StoreError> {
        self.telemetry.candidate_link_prior(binding.clone()).await
    }
    async fn observe_network_prior(
        &self,
        observation: &NetworkPriorObservation,
    ) -> Result<NetworkPrior, StoreError> {
        self.telemetry.observe_prior(observation.clone()).await
    }

    async fn network_prior(
        &self,
        credential_generation: &str,
        client_class: &str,
        network_fingerprint: &str,
    ) -> Result<Option<NetworkPrior>, StoreError> {
        self.telemetry
            .prior(
                credential_generation.to_owned(),
                client_class.to_owned(),
                network_fingerprint.to_owned(),
            )
            .await
    }

    async fn prune_network_priors(&self, before_ms: i64, limit: i64) -> Result<u64, StoreError> {
        self.telemetry.prune_priors(before_ms, limit).await
    }
}

#[async_trait]
impl MetricsStore for HiqliteAuthStore {
    async fn prometheus_store_snapshot_with(
        &self,
        node_id: &str,
        now: i64,
        live_fragment_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<PrometheusStoreSnapshot, StoreError> {
        let live = super::live_engines_param(live_fragment_engines);
        let request_health = super::analysis_request_health_sql("$2", "$3");
        let row = self
            .client()
            .query_consistent_map::<PrometheusStoreRow, _>("prometheus_store_snapshot_with", 
                String::from("SELECT \
                    (SELECT COUNT(*) FROM libraries) AS libraries, \
                    (SELECT COUNT(*) FROM users) AS users, \
                    COALESCE(SUM(state = 'queued'), 0) AS queued, \
                    COALESCE(SUM(state = 'preparing'), 0) AS preparing, \
                    COALESCE(SUM(state = 'ready'), 0) AS ready, \
                    COALESCE(SUM(state = 'failed'), 0) AS failed, \
                    COALESCE(SUM(CASE WHEN state = 'queued' \
                      THEN COALESCE(actual_bytes, reserved_bytes) ELSE 0 END), 0) AS queued_bytes, \
                    COALESCE(SUM(CASE WHEN state = 'preparing' \
                      THEN COALESCE(actual_bytes, reserved_bytes) ELSE 0 END), 0) AS preparing_bytes, \
                    COALESCE(SUM(CASE WHEN state = 'ready' \
                      THEN COALESCE(actual_bytes, reserved_bytes) ELSE 0 END), 0) AS ready_bytes, \
                    COALESCE(SUM(CASE WHEN state = 'failed' \
                      THEN COALESCE(actual_bytes, reserved_bytes) ELSE 0 END), 0) AS failed_bytes, \
                    (SELECT COUNT(*) FROM offline_package_leases lease \
                     JOIN offline_packages active ON active.id = lease.package_id \
                     WHERE active.node_id = $1 AND active.state = 'ready' \
                       AND lease.expires_at > $2) AS active_leases, \
                    (SELECT COALESCE(SUM(location.bytes), 0) \
                     FROM transcode_cache_locations location \
                     WHERE location.node_id = $1 AND location.storage_class = 'local' \
                       AND location.complete = 1 AND EXISTS ( \
                         SELECT 1 FROM offline_packages pinned \
                         WHERE pinned.node_id = location.node_id \
                           AND pinned.recipe_hash = location.recipe_hash \
                           AND pinned.state IN ('queued', 'preparing', 'ready'))) AS pinned_bytes, \
                    (SELECT COALESCE(SUM(status = 'pending'), 0) \
                     FROM watched_outbox) AS outbox_pending, \
                    (SELECT COALESCE(SUM(status = 'ok'), 0) \
                     FROM watched_outbox) AS outbox_ok, \
                    (SELECT COALESCE(SUM(status = 'failed'), 0) \
                     FROM watched_outbox) AS outbox_failed, \
                    (SELECT COALESCE(json_group_array(json_object( \
                        'component', grouped.component, 'state', grouped.durable_state, \
                        'priority', grouped.priority, 'trigger', grouped.trigger, \
                        'count', grouped.depth, \
                        'oldest', grouped.oldest_age_seconds)), '[]') \
                       FROM (SELECT component, \
                              CASE \
                                WHEN last_error_code = 'source_superseded' THEN 'stale' \
                                WHEN state = 'queued' AND not_before_ms > $2 * 1000 THEN 'retry_wait' \
                                WHEN state = 'running' THEN 'claimed' \
                                WHEN state = 'submitted' THEN 'staged' \
                                WHEN state = 'ready' THEN 'published' \
                                WHEN state = 'cancelled' THEN 'canceled' \
                                ELSE state END AS durable_state, \
                              priority, trigger, \
                              COUNT(*) AS depth, \
                              CASE WHEN $2 * 1000 > MIN(created_at_ms) \
                                THEN ($2 * 1000 - MIN(created_at_ms)) / 1000 ELSE 0 END AS oldest_age_seconds \
                         FROM ( \
                           SELECT component, state, last_error_code, not_before_ms, \
                                  priority, trigger, created_at_ms \
                             FROM analysis_requests \
                            WHERE component <> 'fragment_index' \
                               OR NOT EXISTS ( \
                                 SELECT 1 FROM cluster_fragment_index_jobs job \
                                  WHERE job.cache_key = analysis_requests.result_cache_key \
                                    AND job.target_node_id = analysis_requests.target_node_id) \
                           UNION ALL \
                           SELECT 'fragment_index', job.state, job.last_error_code, \
                                  job.not_before_ms, job.priority, job.trigger, job.created_at_ms \
                             FROM cluster_fragment_index_jobs job \
                         ) durable_analysis \
                        GROUP BY component, durable_state, priority, trigger) grouped) AS analysis_queue_json, \
                    (SELECT COALESCE(json_group_array(json_object( \
                        'kind', grouped.kind, 'provenance', grouped.provenance, \
                        'confidence', grouped.confidence, 'count', grouped.count)), '[]') \
                       FROM (SELECT kind, provenance, confidence, COUNT(*) AS count \
                               FROM (SELECT json_extract(marker.value, '$.kind') AS kind, \
                                            json_extract(marker.value, '$.provenance') AS provenance, \
                                            CASE \
                                              WHEN CAST(COALESCE(json_extract(marker.value, '$.confidence_millis'), 0) AS INTEGER) < 500 THEN 'low' \
                                              WHEN CAST(COALESCE(json_extract(marker.value, '$.confidence_millis'), 0) AS INTEGER) < 900 THEN 'medium' \
                                              ELSE 'high' END AS confidence \
                                       FROM timeline_annotation_sets annotation_set, \
                                            json_each(annotation_set.annotations_json) marker \
                                      JOIN files current_file ON current_file.id = annotation_set.file_id \
                                       AND current_file.size = annotation_set.source_size \
                                       AND current_file.mtime = annotation_set.source_mtime \
                                      WHERE NOT EXISTS ( \
                                        SELECT 1 FROM timeline_manual_overrides manual \
                                         WHERE manual.file_id = annotation_set.file_id \
                                           AND manual.kind = json_extract(marker.value, '$.kind') \
                                           AND manual.source_size = annotation_set.source_size \
                                           AND manual.source_mtime = annotation_set.source_mtime) \
                                      UNION ALL \
                                     SELECT kind, 'manual', 'high' \
                                       FROM timeline_manual_overrides manual \
                                       JOIN files current_file ON current_file.id = manual.file_id \
                                        AND current_file.size = manual.source_size \
                                        AND current_file.mtime = manual.source_mtime) \
                              GROUP BY kind, provenance, confidence) grouped) AS analysis_marker_json, \
                    (SELECT COALESCE(json_group_array(json_object( \
                        'event', counter.event, 'reason', counter.reason, \
                        'count', counter.count)), '[]') \
                       FROM analysis_lifecycle_counters counter) AS analysis_lifecycle_json, \
                    (SELECT COUNT(*) FROM cluster_fragment_index_jobs \
                      WHERE state = 'ready' \
                        AND updated_at_ms >= ($2 - 86400) * 1000) AS analysis_ready_24h, \
                    (SELECT COUNT(*) FROM cluster_fragment_index_jobs \
                      WHERE state = 'failed' AND last_error_code = 'attempt_limit' \
                        AND updated_at_ms >= ($2 - 86400) * 1000) AS analysis_attempt_limit_24h, \
                    (SELECT COUNT(*) FROM cluster_fragment_index_jobs \
                      WHERE attempts > 0 \
                        AND updated_at_ms >= ($2 - 86400) * 1000) AS analysis_claimed_24h, \
                    (SELECT COUNT(*) FROM cluster_fragment_index_jobs \
                      WHERE state = 'queued' \
                        AND not_before_ms <= $2 * 1000) AS analysis_claimable, \
                    (SELECT COUNT(*) FROM cluster_fragment_index_jobs \
                      WHERE state = 'running' \
                        AND COALESCE(lease_expires_ms, 0) < $2 * 1000) AS analysis_running_past_lease, \
                    (SELECT COALESCE(MAX(updated_at_ms), 0) FROM cluster_fragment_index_jobs \
                      WHERE state = 'ready') AS analysis_last_ready_at_ms, \
                    (SELECT json_object('jobs', json((SELECT COALESCE(json_group_array(json_object( \
                        'kind', grouped.kind, 'state', grouped.state, 'count', grouped.count, \
                        'oldest_age_ms', MAX(0, $2 * 1000 - grouped.created))), '[]') \
                        FROM (SELECT kind, state, COUNT(*) AS count, MIN(created_at_ms) AS created \
                            FROM background_jobs GROUP BY kind, state LIMIT 128) grouped)), \
                        'source_io_reservations', ((SELECT COUNT(*) FROM background_job_reservations \
                            WHERE (resource_key = 'source_io' OR resource_key GLOB 'source_io:*') AND expires_at_ms > $2 * 1000) \
                            + (SELECT COUNT(*) FROM analysis_source_reservations \
                            WHERE (resource_key = 'source_io' OR resource_key GLOB 'source_io:*') AND expires_at_ms > $2 * 1000)), \
                        'source_recovery_pending', (SELECT COUNT(*) FROM source_leases WHERE expires_at_ms <= $2 * 1000 - 180000), \
                        'source_leases', json_object('playback',(SELECT COUNT(*) FROM source_leases WHERE node_id = $1 AND owner_kind = 'playback'),'job',(SELECT COUNT(*) FROM source_leases WHERE node_id = $1 AND owner_kind = 'job'),'analysis',(SELECT COUNT(*) FROM source_leases WHERE node_id = $1 AND owner_kind = 'analysis'),'lease',(SELECT COUNT(*) FROM source_leases WHERE node_id = $1 AND owner_kind = 'lease'),'offline',(SELECT COUNT(*) FROM source_leases WHERE node_id = $1 AND owner_kind = 'offline')), \
                        'source_readers_per_root', COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'jobs.source_readers_per_root' AND CAST(value AS INTEGER) BETWEEN 1 AND 16), 2), \
                        'source_lease_schema_version', COALESCE((SELECT version FROM source_lease_schema WHERE singleton = 1), 0), \
                        'legacy_pending', (SELECT COUNT(*) FROM background_job_legacy WHERE state = 'awaiting_import'))) AS background_jobs_json, ")
                    + &request_health
                    + " FROM offline_packages WHERE node_id = $1",
                params!(node_id, now, live),
            )
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::Database("Prometheus snapshot returned no row".to_owned()))?;
        row.try_into()
    }
}

const CANONICAL_SETTINGS_GENERATION_PREDICATE: &str = "(\
    (NOT EXISTS (SELECT 1 FROM settings WHERE key = $4) AND $5 = 0) \
    OR EXISTS (SELECT 1 FROM settings WHERE key = $4 \
      AND value = CAST($5 AS TEXT) AND CAST(value AS INTEGER) = $5)\
  )";

#[async_trait]
impl SettingsStore for HiqliteAuthStore {
    async fn resource_capacity_snapshot(
        &self,
    ) -> Result<Option<crate::resource_settings::CapacitySnapshot>, StoreError> {
        use super::planning_capacity as capacity;
        // authority: exact catalog, marker and all four raw keys share ONE
        // committed settings-only read. No prior shape check can race restore.
        let Some(mut rows) = self
            .client()
            .query_planning_map::<ResourceCapacityRow>(
                "resource_capacity_snapshot",
                capacity::settings_statement(),
                params!(),
            )
            .await?
        else {
            return Ok(None);
        };
        if rows.len() != 1 {
            return Err(StoreError::Database(
                "capacity scalar snapshot returned an invalid row count".into(),
            ));
        }
        let row = rows.pop().expect("one scalar row");
        capacity::verified_snapshot(&row.values, &row.catalog, row.marker.as_deref())
    }

    async fn put_resource_capacity(
        &self,
        update: &crate::resource_settings::CapacityUpdate,
    ) -> Result<bool, StoreError> {
        use super::resource_settings_schema as schema;
        let snapshot = self.resource_capacity_snapshot().await?.ok_or_else(|| {
            StoreError::Migration("adaptive resource settings schema unavailable".into())
        })?;
        if snapshot.revision != update.expected_revision {
            return Ok(false);
        }
        let writes = update.writes(&snapshot)?;
        let now = self.now()?;
        let claim = uuid::Uuid::new_v4().to_string();
        let mut statements = vec![(
            schema::CLAIM_SQL,
            params!(claim.clone(), update.expected_revision),
        )];
        statements.extend(
            writes
                .into_iter()
                .map(|(key, value)| (schema::WRITE_SQL, params!(key, value, now, claim.clone()))),
        );
        statements.push((schema::CLEAR_CLAIM_SQL, params!(claim)));
        let results = self
            .client()
            .txn("put_resource_capacity", statements)
            .await?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        // Failed revision CAS leaves ALL conditional writes/clear at zero.
        // Transport failure remains unknown, never a fresh overwrite retry.
        if results.iter().all(|changed| *changed == 0) {
            return Ok(false);
        }
        if !results.iter().all(|changed| *changed == 1) {
            return Err(StoreError::Database(
                "resource settings transaction postconditions disagree".into(),
            ));
        }
        Ok(true)
    }

    async fn ping(&self) -> Result<(), StoreError> {
        self.client().is_healthy_db().await?;
        let sql = "SELECT 1 AS healthy";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<PingRow, _>("ping", sql, params!())
            .await?;
        if rows.len() == 1 && rows[0].healthy == 1 {
            Ok(())
        } else {
            Err(StoreError::Database(
                "replicated readiness query returned an invalid result".to_owned(),
            ))
        }
    }

    async fn get_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let sql = "SELECT value FROM settings WHERE key = $1";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<SettingValueRow, _>("get_setting", sql, params!(key))
            .await?;
        Ok(rows.into_iter().next().map(|row| row.value))
    }

    async fn get_or_init_setting(&self, key: &str, seed: &str) -> Result<String, StoreError> {
        crate::resource_settings::validate_legacy_keys([key])?;
        let now = self.now()?;
        // Startup runs this on every boot and exits when it fails, so a brief
        // stall must not. Replaying is exact: whether or not the timed-out
        // attempt committed, the first row stays and the read returns it.
        self.execute_idempotent(
            "get_or_init_setting",
            "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
             ON CONFLICT(key) DO NOTHING",
            params!(key, seed, now),
        )
        .await?;
        self.get_setting(key).await?.ok_or_else(|| {
            StoreError::Database(format!("setting {key} missing after initialization"))
        })
    }

    async fn get_setting_pair(
        &self,
        first: &str,
        second: &str,
    ) -> Result<(Option<String>, Option<String>), StoreError> {
        let sql = "SELECT key, value FROM settings WHERE key = $1 OR key = $2 ORDER BY key";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map_scoped::<SettingEntryRow, _>(
                "get_setting_pair",
                sql,
                params!(first, second),
                AuthorityReadScope::settings_pair(first, second),
            )
            .await?;
        let mut pair = (None, None);
        for row in rows {
            if row.key == first {
                pair.0 = Some(row.value.clone());
            }
            if row.key == second {
                pair.1 = Some(row.value);
            }
        }
        Ok(pair)
    }

    async fn get_settings(
        &self,
        keys: &[&str],
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        let keys = super::selected_settings_json(keys)?;
        // authority: related playback preferences share one committed settings snapshot.
        let rows = self.client().query_consistent_map::<SettingEntryRow, _>("get_settings", 
            "SELECT key, value FROM settings WHERE key IN (SELECT value FROM json_each($1)) ORDER BY key",
            params!(keys),
        ).await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    async fn settings_snapshot(
        &self,
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        let sql = "SELECT key, value FROM settings ORDER BY key";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<SettingEntryRow, _>("settings_snapshot", sql, params!())
            .await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    async fn settings_with_prefix(
        &self,
        prefix: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, StoreError> {
        let sql = "SELECT key, value FROM settings \
                   WHERE key >= $1 AND key < $1 || char(1114111) ORDER BY key";
        validate_sql(sql)?;
        let rows = self
            .client()
            // authority: the caller acts on, changes and removes these records.
            .query_consistent_map::<SettingEntryRow, _>(
                "settings_with_prefix",
                sql,
                params!(prefix),
            )
            .await?;
        Ok(rows.into_iter().map(|row| (row.key, row.value)).collect())
    }

    async fn delete_settings(&self, keys: &[&str]) -> Result<(), StoreError> {
        crate::resource_settings::validate_legacy_keys(keys.iter().copied())?;
        let keys = super::selected_settings_json(keys)?;
        self.execute_idempotent(
            "delete_settings",
            "DELETE FROM settings WHERE key IN (SELECT value FROM json_each($1))",
            params!(keys),
        )
        .await?;
        Ok(())
    }

    async fn local_setting_hint(&self, key: &str) -> Result<Option<String>, StoreError> {
        let sql = "SELECT value FROM settings WHERE key = $1";
        validate_sql(sql)?;
        // `query_map` reads this node's replica: no leader round trip and no
        // proposal. See the trait method for why a stale answer is safe.
        let rows = self
            .client()
            .query_map::<SettingValueRow, _>("local_setting_hint", sql, params!(key))
            .await?;
        Ok(rows.into_iter().next().map(|row| row.value))
    }

    async fn put_setting(&self, key: &str, value: &str) -> Result<(), StoreError> {
        crate::resource_settings::validate_legacy_keys([key])?;
        let now = self.now()?;
        self.execute_idempotent(
            "put_setting",
            "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
             ON CONFLICT(key) DO UPDATE SET \
             value = excluded.value, updated_at = excluded.updated_at",
            params!(key, value, now),
        )
        .await?;
        Ok(())
    }

    async fn put_setting_if_absent(&self, key: &str, value: &str) -> Result<bool, StoreError> {
        crate::resource_settings::validate_legacy_keys([key])?;
        let now = self.now()?;
        Ok(self
            .execute(
                "put_setting_if_absent",
                "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
                 ON CONFLICT(key) DO NOTHING",
                params!(key, value, now),
            )
            .await?
            == 1)
    }

    async fn put_setting_if_absent_if_artwork_repair_current(
        &self,
        key: &str,
        value: &str,
        expected_item_id: i64,
        fence: &ArtworkRepairFence,
    ) -> Result<bool, StoreError> {
        crate::resource_settings::validate_legacy_keys([key])?;
        let now = self.now()?;
        Ok(self
            .execute(
                "put_setting_if_absent_if_artwork_repair_current",
                "INSERT INTO settings (key, value, updated_at) \
                 SELECT $1, $2, $3 WHERE $4 = $5 AND EXISTS (\
                   SELECT 1 FROM cluster_artwork_repairs \
                   WHERE item_id = $5 AND owner_node_id = $6 AND leader_term = $7 \
                     AND generation = $8) \
                 ON CONFLICT(key) DO NOTHING",
                params!(
                    key,
                    value,
                    now,
                    expected_item_id,
                    fence.item_id,
                    fence.owner_node_id.as_str(),
                    fence.leader_term,
                    fence.generation
                ),
            )
            .await?
            == 1)
    }

    async fn prune_unreferenced_book_cover_origins(
        &self,
        filename: &str,
    ) -> Result<usize, StoreError> {
        self.execute(
            "prune_unreferenced_book_cover_origins",
            "DELETE FROM settings
              WHERE substr(key, 1, 27) = 'internal.book_cover_origin.'
                AND json_extract(CASE WHEN json_valid(value) THEN value ELSE '{}' END,
                                 '$.filename') = $1
                AND NOT EXISTS (
                    SELECT 1 FROM items WHERE poster_path = $1 OR backdrop_path = $1)",
            params!(filename),
        )
        .await
    }

    async fn put_settings(&self, values: &[(&str, &str)]) -> Result<(), StoreError> {
        crate::resource_settings::validate_legacy_keys(values.iter().map(|(key, _)| *key))?;
        let now = self.now()?;
        let sql = "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, $3) \
                   ON CONFLICT(key) DO UPDATE SET \
                   value = excluded.value, updated_at = excluded.updated_at";
        validate_sql(sql)?;
        self.client()
            .txn(
                "put_settings",
                values
                    .iter()
                    .map(|(key, value)| (sql.to_owned(), params!(*key, *value, now))),
            )
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(())
    }

    async fn put_auth_token_policy(
        &self,
        values: &[(&str, &str)],
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        if values.iter().any(|(key, _)| {
            !matches!(
                *key,
                keys::AUTH_TOKEN_EXPIRY_ENABLED
                    | keys::AUTH_TOKEN_IDLE_DAYS
                    | keys::AUTH_TOKEN_EXPIRY_SINCE
            )
        }) {
            return Err(StoreError::Database("invalid token policy key".to_owned()));
        }
        if values.is_empty() {
            return Ok(true);
        }
        let Some(claim) = claim else {
            // Before membership activation the raw Store has no lease table.
            // After activation the persisted policy guards reject this legacy
            // path; only the claim-checked transaction below can then write.
            self.put_settings(values).await?;
            return Ok(true);
        };
        let now = self.now()?;
        let claim_id = claim.as_str();
        let sql = AUTH_TOKEN_POLICY_WRITE_SQL;
        let changed = self
            .credential_mutation(
                "put_auth_token_policy",
                values
                    .iter()
                    .map(|(key, value)| (sql, params!(*key, *value, now, claim_id)))
                    .collect(),
            )
            .await?;
        Ok(changed.iter().all(|count| *count == 1))
    }

    async fn put_settings_if_generation(
        &self,
        generation_key: &str,
        expected_generation: i64,
        values: &[(&str, &str)],
    ) -> Result<bool, StoreError> {
        validate_generated_settings(generation_key, expected_generation, values)?;
        let now = self.now()?;
        let sql = format!(
            "INSERT INTO settings (key, value, updated_at) \
             SELECT $1, $2, $3 WHERE {CANONICAL_SETTINGS_GENERATION_PREDICATE} \
             ON CONFLICT(key) DO UPDATE SET \
             value = excluded.value, updated_at = excluded.updated_at"
        );
        validate_sql(&sql)?;
        let mut ordered = values
            .iter()
            .filter(|(key, _)| *key != generation_key)
            .copied()
            .collect::<Vec<_>>();
        ordered.extend(
            values
                .iter()
                .filter(|(key, _)| *key == generation_key)
                .copied(),
        );
        let ai = generation_key == super::ai_subtitles::SETTINGS_GENERATION_KEY;
        let mut statements = Vec::with_capacity(ordered.len() + 2);
        if ai {
            statements.push((
                super::ai_subtitle_compat::BEGIN_MIRROR.to_owned(),
                params!(),
            ));
        }
        statements.extend(ordered.iter().map(|(key, value)| {
            (
                sql.clone(),
                params!(*key, *value, now, generation_key, expected_generation),
            )
        }));
        if ai {
            statements.push((super::ai_subtitle_compat::END_MIRROR.to_owned(), params!()));
        }
        let results = self
            .client()
            .txn("put_settings_if_generation", statements)
            .await
            .map_err(database_error)?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        Ok(!results.is_empty() && results.into_iter().all(|changed| changed == 1))
    }

    async fn instance_id(&self) -> Result<String, StoreError> {
        self.get_setting(keys::INSTANCE_ID).await?.ok_or_else(|| {
            StoreError::Database("instance.id missing — migration invariant broken".to_owned())
        })
    }
}

#[async_trait]
impl UserStore for HiqliteAuthStore {
    async fn count_users(&self) -> Result<i64, StoreError> {
        let sql = "SELECT COUNT(*) AS count FROM users";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<CountRow, _>("count_users", sql, params!())
            .await?;
        one_count(rows)
    }

    async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        is_admin: bool,
    ) -> Result<User, StoreError> {
        let now = self.now()?;
        let sql = format!(
            "INSERT INTO users (id, username, password_hash, is_admin, created_at) \
             SELECT {}, $1, $2, $3, $4 \
             RETURNING id, username, password_hash, is_admin, created_at",
            super::user_identity::NEXT_ID
        );
        validate_sql(&sql)?;
        let row = self
            .client()
            .execute_returning_map_one::<_, UserRow>(
                "create_user",
                sql,
                params!(username, password_hash, is_admin, now),
            )
            .await?;
        Ok(row.into())
    }

    async fn get_user(&self, id: i64) -> Result<Option<User>, StoreError> {
        self.user_optional::<UserRow>(
            "get_user",
            "SELECT id, username, password_hash, is_admin, created_at
             FROM users WHERE id = $1",
            params!(id),
        )
        .await
        .map(|row| row.map(Into::into))
    }

    async fn user_exists(&self, id: i64) -> Result<bool, StoreError> {
        self.user_optional::<IdRow>(
            "user_exists",
            "SELECT id FROM users WHERE id = $1",
            params!(id),
        )
        .await
        .map(|row| row.is_some())
    }

    async fn get_user_by_username(&self, username: &str) -> Result<Option<User>, StoreError> {
        self.user_optional::<UserRow>(
            "get_user_by_username",
            "SELECT id, username, password_hash, is_admin, created_at
             FROM users WHERE username = $1",
            params!(username),
        )
        .await
        .map(|row| row.map(Into::into))
    }

    async fn list_users(&self) -> Result<Vec<User>, StoreError> {
        let sql = "SELECT id, username, password_hash, is_admin, created_at \
                   FROM users ORDER BY username";
        validate_sql(sql)?;
        Ok(self
            .client()
            .query_consistent_map::<UserRow, _>("list_users", sql, params!())
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn list_users_page(&self, after_id: i64, limit: i64) -> Result<Vec<User>, StoreError> {
        if after_id < 0 || !(1..=256).contains(&limit) {
            return Err(StoreError::Task("invalid bounded user page".to_owned()));
        }
        let sql = "SELECT id, username, password_hash, is_admin, created_at \
                   FROM users WHERE id > $1 ORDER BY id LIMIT $2";
        validate_sql(sql)?;
        Ok(self
            .client()
            .query_consistent_map::<UserRow, _>("list_users_page", sql, params!(after_id, limit))
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn delete_user(&self, id: i64) -> Result<bool, StoreError> {
        self.delete_user_row(
            "delete_user",
            id,
            "DELETE FROM users WHERE id = $1",
            params!(id),
        )
        .await
    }

    async fn delete_user_preserving_admin(
        &self,
        id: i64,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        let (delete, params) = match claim {
            Some(claim) => (
                "DELETE FROM users
                     WHERE id = $1
                       AND (is_admin = 0 OR EXISTS (
                         SELECT 1 FROM users AS other
                         WHERE other.is_admin = 1 AND other.id != $1
                       ))
                       AND EXISTS (
                         SELECT 1 FROM cluster_cache_admin_revocation_leases
                         WHERE claim_id = $2
                       )",
                params!(id, claim.as_str()),
            ),
            None => (
                "DELETE FROM users
                     WHERE id = $1
                       AND (is_admin = 0 OR EXISTS (
                         SELECT 1 FROM users AS other
                         WHERE other.is_admin = 1 AND other.id != $1
                       ))",
                params!(id),
            ),
        };
        self.delete_user_row("delete_user_preserving_admin", id, delete, params)
            .await
    }

    async fn user_has_open_adaptive_playback(&self, id: i64) -> Result<bool, StoreError> {
        use super::adaptive_resource_attempts::owner_retirement as retirement;

        let method = "user_has_open_adaptive_playback";
        if self.adaptive_ledger(method).await? == retirement::ABSENT {
            return Ok(false);
        }
        Ok(one_count(
            self.client()
                // authority: names the reason of a deletion that was just refused.
                .query_consistent_map::<CountRow, _>(
                    method,
                    retirement::has_open_work(),
                    params!(id),
                )
                .await?,
        )? == 1)
    }

    async fn count_admins(&self) -> Result<i64, StoreError> {
        let sql = "SELECT COUNT(*) AS count FROM users WHERE is_admin = 1";
        validate_sql(sql)?;
        let rows = self
            .client()
            .query_consistent_map::<CountRow, _>("count_admins", sql, params!())
            .await?;
        one_count(rows)
    }

    async fn set_password(&self, id: i64, password_hash: &str) -> Result<bool, StoreError> {
        // hiqlite binds by SQLite parameter index, and `$N` is a named
        // parameter whose index follows first appearance. Keep `$1` first in
        // the SQL even when the SET clause precedes the predicate.
        Ok(self
            .credential_mutation(
                "set_password",
                vec![(
                    "UPDATE users SET password_hash = $1 WHERE id = $2",
                    params!(password_hash, id),
                )],
            )
            .await?[0]
            > 0)
    }

    async fn reset_password_and_revoke_tokens(
        &self,
        id: i64,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        let results = match claim {
            Some(claim) => {
                self.credential_mutation(
                    "reset_password_and_revoke_tokens",
                    vec![
                        (
                            "UPDATE users SET password_hash = $1
                             WHERE id = $2 AND EXISTS (
                               SELECT 1 FROM cluster_cache_admin_revocation_leases
                               WHERE claim_id = $3
                             )",
                            params!(password_hash, id, claim.as_str()),
                        ),
                        (
                            "DELETE FROM tokens WHERE user_id = $1 AND EXISTS (
                               SELECT 1 FROM cluster_cache_admin_revocation_leases
                               WHERE claim_id = $2
                             )",
                            params!(id, claim.as_str()),
                        ),
                    ],
                )
                .await?
            }
            None => {
                self.credential_mutation(
                    "reset_password_and_revoke_tokens",
                    vec![
                        (
                            "UPDATE users SET password_hash = $1 WHERE id = $2",
                            params!(password_hash, id),
                        ),
                        ("DELETE FROM tokens WHERE user_id = $1", params!(id)),
                    ],
                )
                .await?
            }
        };
        let mut results = results.into_iter();
        let changed = results.next().ok_or_else(|| {
            StoreError::Database("password transaction returned no result".into())
        })?;
        results
            .next()
            .ok_or_else(|| StoreError::Database("token transaction returned no result".into()))?;
        Ok(changed > 0)
    }

    async fn promote_user_and_reset_password(
        &self,
        id: i64,
        password_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        let results = match claim {
            Some(claim) => {
                self.credential_mutation(
                    "promote_user_and_reset_password",
                    vec![
                        (
                            "UPDATE users SET password_hash = $1, is_admin = 1
                             WHERE id = $2 AND EXISTS (
                               SELECT 1 FROM cluster_cache_admin_revocation_leases
                               WHERE claim_id = $3
                             )",
                            params!(password_hash, id, claim.as_str()),
                        ),
                        (
                            "DELETE FROM tokens WHERE user_id = $1 AND EXISTS (
                               SELECT 1 FROM cluster_cache_admin_revocation_leases
                               WHERE claim_id = $2
                             )",
                            params!(id, claim.as_str()),
                        ),
                    ],
                )
                .await?
            }
            None => {
                self.credential_mutation(
                    "promote_user_and_reset_password",
                    vec![
                        (
                            "UPDATE users SET password_hash = $1, is_admin = 1 WHERE id = $2",
                            params!(password_hash, id),
                        ),
                        ("DELETE FROM tokens WHERE user_id = $1", params!(id)),
                    ],
                )
                .await?
            }
        };
        let mut results = results.into_iter();
        let changed = results.next().ok_or_else(|| {
            StoreError::Database("promotion transaction returned no result".into())
        })?;
        results
            .next()
            .ok_or_else(|| StoreError::Database("token transaction returned no result".into()))?;
        Ok(changed > 0)
    }

    async fn set_admin(&self, id: i64, is_admin: bool) -> Result<bool, StoreError> {
        Ok(self
            .credential_mutation(
                "set_admin",
                vec![(
                    "UPDATE users SET is_admin = $1 WHERE id = $2",
                    params!(is_admin, id),
                )],
            )
            .await?[0]
            > 0)
    }

    async fn demote_user_preserving_admin(
        &self,
        id: i64,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        let statement = match claim {
            Some(claim) => (
                "UPDATE users SET is_admin = 0
                     WHERE id = $1
                       AND (is_admin = 0 OR EXISTS (
                         SELECT 1 FROM users AS other
                         WHERE other.is_admin = 1 AND other.id != $1
                       ))
                       AND EXISTS (
                         SELECT 1 FROM cluster_cache_admin_revocation_leases
                         WHERE claim_id = $2
                       )",
                params!(id, claim.as_str()),
            ),
            None => (
                "UPDATE users SET is_admin = 0
                     WHERE id = $1
                       AND (is_admin = 0 OR EXISTS (
                         SELECT 1 FROM users AS other
                         WHERE other.is_admin = 1 AND other.id != $1
                       ))",
                params!(id),
            ),
        };
        let changed = self
            .credential_mutation("demote_user_preserving_admin", vec![statement])
            .await?[0];
        Ok(changed > 0)
    }

    async fn delete_tokens_for_user(&self, user_id: i64) -> Result<u64, StoreError> {
        Ok(self
            .credential_mutation(
                "delete_tokens_for_user",
                vec![("DELETE FROM tokens WHERE user_id = $1", params!(user_id))],
            )
            .await?[0] as u64)
    }

    async fn create_token(
        &self,
        token_hash: &str,
        user_id: i64,
        device: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        // Defence in depth behind the login admission check, so a replicated
        // row never carries a label above the documented byte bound.
        let device = bounded_device_label(device.map(str::to_owned));
        self.credential_mutation(
            "create_token",
            vec![(
                "INSERT INTO tokens \
             (token_hash, user_id, device, created_at, last_seen_at) \
             VALUES ($1, $2, $3, $4, $4)",
                params!(token_hash, user_id, device, now),
            )],
        )
        .await?;
        Ok(())
    }

    async fn create_token_if_password_matches(
        &self,
        token_hash: &str,
        user_id: i64,
        device: Option<&str>,
        expected_password_hash: &str,
    ) -> Result<bool, StoreError> {
        let now = self.now()?;
        let device = bounded_device_label(device.map(str::to_owned));
        Ok(self
            .credential_mutation(
                "create_token_if_password_matches",
                vec![(
                    "INSERT INTO tokens \
                 (token_hash, user_id, device, created_at, last_seen_at) \
                 SELECT $1, id, $2, $3, $3 FROM users \
                 WHERE id = $4 AND password_hash = $5",
                    params!(token_hash, device, now, user_id, expected_password_hash),
                )],
            )
            .await?[0]
            > 0)
    }

    async fn authenticate_token_for(
        &self,
        token_hash: &str,
        audience: super::TokenAudience,
    ) -> Result<TokenAuthentication, StoreError> {
        Ok(self
            .authenticate_token_proof_for(token_hash, audience)
            .await?
            .authentication)
    }

    async fn authenticate_token_proof_for(
        &self,
        token_hash: &str,
        audience: super::TokenAudience,
    ) -> Result<crate::store::TokenAuthenticationProof, StoreError> {
        // A handoff token is never a row in `tokens`; its own table answers.
        if audience == super::TokenAudience::PlaybackHandoff {
            return Ok(crate::store::TokenAuthenticationProof::uncached(match self
                .authenticate_playback_handoff("authenticate_token_for", token_hash)
                .await?
            {
                Some(user) => TokenAuthentication::Authenticated(user),
                None => TokenAuthentication::Unknown,
            }));
        }
        // Capture before the authoritative read: an in-process snapshot may
        // replace the SQLite image without replacing this Store's Arc.
        let source_image = self.client().token_image_source();
        // The expiry policy rides the same consistent read as the token row:
        // no extra round trip per request, and every voter judges a token
        // against the committed policy rather than a node-local cache.
        // Replicated statements introduce `$n` in order of first appearance,
        // and the three setting keys appear in the projection before the
        // token predicate, so the digest is `$4`.
        let sql = "SELECT u.id, u.username, u.password_hash, u.is_admin, u.created_at, \
                          t.last_seen_at, \
                          (SELECT value FROM settings WHERE key = $1) AS expiry_enabled, \
                          (SELECT value FROM settings WHERE key = $2) AS expiry_idle_days, \
                          (SELECT value FROM settings WHERE key = $3) AS expiry_since \
                 FROM users u JOIN tokens t ON t.user_id = u.id \
                 WHERE t.token_hash = $4 \
                   AND ($5 = 'native') = NOT EXISTS ( \
                     SELECT 1 FROM jellyfin_login_tokens l WHERE l.token_hash = t.token_hash)";
        validate_sql(sql)?;
        trace_statement("authenticate_token", sql);
        let mut rows = self
            .client()
            .query_consistent_map::<TokenUserRow, _>(
                "authenticate_token_for",
                sql,
                params!(
                    keys::AUTH_TOKEN_EXPIRY_ENABLED,
                    keys::AUTH_TOKEN_IDLE_DAYS,
                    keys::AUTH_TOKEN_EXPIRY_SINCE,
                    token_hash,
                    audience.as_str()
                ),
            )
            .await?;
        let Some(row) = rows.pop() else {
            // Not a sign-in. A native bearer may still be a personal access
            // token, which lives in its own table and follows its own end
            // date rather than the idle policy. Never a cached proof lease.
            let personal = if audience == super::TokenAudience::Native {
                super::AccessTokenStore::personal_access_token_authenticate(self, token_hash)
                    .await?
            } else {
                None
            };
            return Ok(crate::store::TokenAuthenticationProof::personal_access_token(personal));
        };
        let now = self.now()?;
        if let Some(policy) = row
            .expiry
            .filter(|policy| policy.is_expired(row.last_seen_at, now))
        {
            // No activity refresh: touching an expired token would revive it.
            return Ok(crate::store::TokenAuthenticationProof::uncached(
                TokenAuthentication::Expired {
                    idle_days: policy.idle_days,
                },
            ));
        }
        self.refresh_token_activity_if_due(token_hash, row.last_seen_at, now)
            .await?;
        let mut proof = crate::store::TokenAuthenticationProof::authenticated(
            row.user.into(),
            now,
            row.last_seen_at,
            row.expiry,
        );
        if source_image
            .as_ref()
            .is_none_or(|source| !source.still_valid())
        {
            // None does not distinguish an immutable remote client from an
            // unknown local source. Preserve authentication, decline reuse.
            proof.lease = None;
        } else if let Some(lease) = proof.lease.as_mut() {
            lease.source_image = source_image;
        }
        Ok(proof)
    }

    async fn delete_token(&self, token_hash: &str) -> Result<bool, StoreError> {
        Ok(self
            .credential_mutation(
                "delete_token",
                vec![(
                    "DELETE FROM tokens WHERE token_hash = $1",
                    params!(token_hash),
                )],
            )
            .await?[0]
            > 0)
    }

    async fn delete_token_with_cache_admin_claim(
        &self,
        token_hash: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<bool, StoreError> {
        let statement = match claim {
            Some(claim) => (
                "DELETE FROM tokens WHERE token_hash = $1 AND EXISTS (
                       SELECT 1 FROM cluster_cache_admin_revocation_leases
                       WHERE claim_id = $2
                     )",
                params!(token_hash, claim.as_str()),
            ),
            None => (
                "DELETE FROM tokens WHERE token_hash = $1",
                params!(token_hash),
            ),
        };
        let changed = self
            .credential_mutation("delete_token_with_cache_admin_claim", vec![statement])
            .await?[0];
        Ok(changed > 0)
    }

    async fn list_tokens_for_user(&self, user_id: i64) -> Result<Vec<TokenSummary>, StoreError> {
        // `substr` counts characters, so `$2` characters is at most four times
        // that many bytes: no whole legacy label crosses the Raft read path,
        // and `TokenSummaryRow` trims what is left to the exact byte bound.
        // Replicated statements must introduce `$n` in order of first
        // appearance, and the label cap appears in the projection list before
        // the user predicate, so it is `$1`.
        let sql = "SELECT substr(token_hash, 1, 8) AS token_hash_prefix, \
                          substr(device, 1, $1) AS device, created_at, last_seen_at \
                   FROM (SELECT token_hash, device, created_at, last_seen_at \
                         FROM tokens WHERE user_id = $2 \
                         UNION ALL \
                         SELECT h.token_hash, h.device, h.created_at, h.created_at \
                         FROM playback_handoffs_tokens h \
                         WHERE h.user_id = $2 AND h.expires_at > $3 \
                           AND EXISTS (SELECT 1 FROM tokens s \
                                       WHERE s.token_hash = h.source_token_hash \
                                         AND s.user_id = h.user_id)) \
                   ORDER BY created_at, token_hash LIMIT $4";
        validate_sql(sql)?;
        Ok(self
            .client()
            .query_consistent_map::<TokenSummaryRow, _>(
                "list_tokens_for_user",
                sql,
                params!(
                    MAX_DEVICE_LABEL_BYTES as i64,
                    user_id,
                    self.now()?,
                    TOKEN_SUMMARY_MAX as i64
                ),
            )
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn put_device_caps(
        &self,
        token_hash: &str,
        caps: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        // This replica's copy decides whether to write at all: an unchanged
        // document is the common case, and it must not cost a Raft entry.
        // The upsert's own predicate is what holds across replicas.
        let current = self
            .client()
            .query_map::<DeviceCapsCurrentRow, _>(
                "put_device_caps",
                super::playback_device_caps::CURRENT,
                params!(token_hash),
            )
            .await?;
        if current.first().map(|row| row.caps.as_str()) == Some(caps) {
            return Ok(false);
        }
        Ok(self
            .execute_idempotent(
                "put_device_caps",
                super::playback_device_caps::UPSERT,
                params!(caps, now, token_hash),
            )
            .await?
            > 0)
    }

    async fn device_caps_for_user(
        &self,
        user_id: i64,
    ) -> Result<Vec<PlaybackDeviceCaps>, StoreError> {
        let rows = self
            .client()
            .query_map::<DeviceCapsListRow, _>(
                "device_caps_for_user",
                super::playback_device_caps::list_for_user_sql(),
                params!(
                    MAX_DEVICE_LABEL_BYTES as i64,
                    keys::AUTH_TOKEN_EXPIRY_ENABLED,
                    keys::AUTH_TOKEN_IDLE_DAYS,
                    keys::AUTH_TOKEN_EXPIRY_SINCE,
                    user_id,
                    TOKEN_SUMMARY_MAX as i64
                ),
            )
            .await?;
        Ok(super::playback_device_caps::live(
            rows.into_iter().map(|row| row.0).collect(),
            self.now()?,
        ))
    }

    async fn device_caps_for_all_users(&self) -> Result<Vec<PlaybackDeviceCaps>, StoreError> {
        let rows = self
            .client()
            .query_map::<DeviceCapsListRow, _>(
                "device_caps_for_all_users",
                super::playback_device_caps::list_all_sql(),
                params!(
                    MAX_DEVICE_LABEL_BYTES as i64,
                    keys::AUTH_TOKEN_EXPIRY_ENABLED,
                    keys::AUTH_TOKEN_IDLE_DAYS,
                    keys::AUTH_TOKEN_EXPIRY_SINCE,
                    super::playback_device_caps::DEVICE_CAPS_LIST_MAX as i64
                ),
            )
            .await?;
        Ok(super::playback_device_caps::live(
            rows.into_iter().map(|row| row.0).collect(),
            self.now()?,
        ))
    }

    async fn delete_token_by_prefix_for_user(
        &self,
        user_id: i64,
        prefix: &str,
        claim: Option<&CacheAdminMutationClaim>,
    ) -> Result<DeleteTokenByPrefixOutcome, StoreError> {
        let statement = match claim {
            Some(claim) => (
                "DELETE FROM tokens \
                 WHERE user_id = $1 AND substr(token_hash, 1, 8) = $2 \
                   AND (SELECT COUNT(*) FROM tokens \
                        WHERE user_id = $1 AND substr(token_hash, 1, 8) = $2) = 1 \
                   AND EXISTS (SELECT 1 FROM cluster_cache_admin_revocation_leases \
                               WHERE claim_id = $3)",
                params!(user_id, prefix, claim.as_str()),
            ),
            None => (
                "DELETE FROM tokens \
                 WHERE user_id = $1 AND substr(token_hash, 1, 8) = $2 \
                   AND (SELECT COUNT(*) FROM tokens \
                        WHERE user_id = $1 AND substr(token_hash, 1, 8) = $2) = 1",
                params!(user_id, prefix),
            ),
        };
        if self
            .credential_mutation("delete_token_by_prefix_for_user", vec![statement])
            .await?[0]
            > 0
        {
            return Ok(DeleteTokenByPrefixOutcome::Deleted);
        }
        let count_sql = "SELECT COUNT(*) AS count FROM tokens \
                         WHERE user_id = $1 AND substr(token_hash, 1, 8) = $2";
        validate_sql(count_sql)?;
        let count = one_count(
            self.client()
                .query_consistent_map::<CountRow, _>(
                    "delete_token_by_prefix_for_user",
                    count_sql,
                    params!(user_id, prefix),
                )
                .await?,
        )?;
        Ok(match count {
            0 => DeleteTokenByPrefixOutcome::NotFound,
            1 => DeleteTokenByPrefixOutcome::ClaimLost,
            _ => DeleteTokenByPrefixOutcome::Ambiguous,
        })
    }
}

#[async_trait]
impl ApiKeyStore for HiqliteAuthStore {
    async fn create_api_key(
        &self,
        name: &str,
        key_hash: &str,
        scopes: &[String],
    ) -> Result<ApiKey, StoreError> {
        let now = self.now()?;
        let scopes = serde_json::to_string(scopes)
            .map_err(|error| StoreError::Database(error.to_string()))?;
        let sql = "INSERT INTO api_keys \
                   (name, key_hash, scopes, created_at, disabled) \
                   VALUES ($1, $2, $3, $4, 0) \
                   RETURNING id, name, key_hash, scopes, created_at, last_used_at, disabled";
        validate_sql(sql)?;
        let row = self
            .client()
            .execute_returning_map_one::<_, ApiKeyRow>(
                "create_api_key",
                sql,
                params!(name, key_hash, scopes, now),
            )
            .await?;
        Ok(row.into())
    }

    async fn list_api_keys(&self) -> Result<Vec<ApiKey>, StoreError> {
        let sql = "SELECT id, name, key_hash, scopes, created_at, last_used_at, disabled \
                   FROM api_keys ORDER BY created_at, id";
        validate_sql(sql)?;
        Ok(self
            .client()
            .query_consistent_map::<ApiKeyRow, _>("list_api_keys", sql, params!())
            .await?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    async fn api_key_for_hash(&self, key_hash: &str) -> Result<Option<ApiKey>, StoreError> {
        self.key_optional(
            "api_key_for_hash",
            "SELECT id, name, key_hash, scopes, created_at, last_used_at, disabled \
             FROM api_keys WHERE key_hash = $1",
            params!(key_hash),
        )
        .await
    }

    async fn touch_api_key(&self, id: i64) -> Result<(), StoreError> {
        let now = self.now()?;
        self.refresh_api_key_activity(id, now).await
    }

    async fn delete_api_key(&self, id: i64) -> Result<bool, StoreError> {
        Ok(self
            .execute(
                "delete_api_key",
                "DELETE FROM api_keys WHERE id = $1",
                params!(id),
            )
            .await?
            > 0)
    }

    async fn set_api_key_disabled(&self, id: i64, disabled: bool) -> Result<bool, StoreError> {
        Ok(self
            .execute(
                "set_api_key_disabled",
                "UPDATE api_keys SET disabled = $1 WHERE id = $2",
                params!(disabled, id),
            )
            .await?
            > 0)
    }
}

trait Clock: Send + Sync {
    fn now(&self) -> Result<i64, StoreError>;
}

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now(&self) -> Result<i64, StoreError> {
        Ok(self.0)
    }
}

/// Unix milliseconds, for the node-local sidecar rows that are compared
/// against a millisecond deadline computed somewhere else.
///
/// Deliberately not a `Clock`: that trait answers in seconds and is injected
/// with a fixed *seconds* value at bootstrap, so widening it would silently
/// rescale the auth-activity refresh it exists for.
fn sidecar_unix_ms() -> Result<i64, StoreError> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| StoreError::Task(format!("system clock before unix epoch: {error}")))?
        .as_millis();
    i64::try_from(millis)
        .map_err(|_| StoreError::Task("system clock exceeds i64 unix milliseconds".to_owned()))
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Result<i64, StoreError> {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| StoreError::Task(format!("system clock before unix epoch: {error}")))?
            .as_secs();
        i64::try_from(seconds)
            .map_err(|_| StoreError::Task("system clock exceeds i64 unix seconds".to_owned()))
    }
}

// Which write floors a replicated statement raises: `settings` and `files`,
// written directly, through a trigger or by a cascade.
use super::applied_view::WrittenTables;

pub(super) fn validate_sql(sql: &str) -> Result<(), StoreError> {
    if sql.contains("__PLURX_") {
        for layout in [
            super::hiqlite_sessions::SessionLayout::Legacy,
            super::hiqlite_sessions::SessionLayout::Principal,
        ] {
            let resolved = super::hiqlite_sessions::resolve_session_sql(sql, layout)?;
            validate_sql_with_refusal_counter(&resolved, &STORE_VALIDATION_REFUSALS)?;
        }
        return Ok(());
    }
    validate_sql_with_refusal_counter(sql, &STORE_VALIDATION_REFUSALS)
}

/// The replicated twin of `sqlite::trace_statement`: the SQL a hot read is
/// about to send, at TRACE under `plurx_core::store::hiqlite`, so K-05's
/// query-plan protocol can take each plan on the statement as executed on
/// this backend too (section 3.4 step 5).
pub(super) fn trace_statement(statement: &'static str, sql: &str) {
    tracing::trace!(target: "plurx_core::store::hiqlite", statement, sql, "hiqlite statement");
}

fn validate_sql_with_refusal_counter(sql: &str, refusals: &AtomicU64) -> Result<(), StoreError> {
    let result = ReplicatedSql::new(sql)
        .map(|_| ())
        .map_err(|error| StoreError::Database(error.to_string()))
        .and_then(|()| validate_parameter_order(sql));
    if result.is_err() {
        StoreOperationMetrics::saturating_add(refusals, 1);
    }
    result
}

/// hiqlite binds parameters with rusqlite's numeric parameter index. SQLite
/// treats `$N` as a *named* parameter, so its index is assigned by first
/// appearance rather than by the number after `$`. Requiring first appearance
/// to be `$1`, `$2`, ... keeps `params!(...)` aligned with the statement.
fn validate_parameter_order(sql: &str) -> Result<(), StoreError> {
    let bytes = sql.as_bytes();
    let mut index = 0;
    let mut next = 1_u32;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                let quote = bytes[index];
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == quote {
                        if bytes.get(index + 1) == Some(&quote) {
                            index += 2;
                        } else {
                            index += 1;
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'[' => {
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == b']' {
                        if bytes.get(index + 1) == Some(&b']') {
                            index += 2;
                        } else {
                            index += 1;
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index += 2;
                while index < bytes.len() && !matches!(bytes[index], b'\n' | b'\r') {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index += 2;
                while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/')
                {
                    index += 1;
                }
                index = (index + 2).min(bytes.len());
            }
            b'$' if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) => {
                let start = index + 1;
                index = start;
                while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                    index += 1;
                }
                let token = &sql[start..index];
                if token.len() > 1 && token.starts_with('0') {
                    return Err(StoreError::Database(format!(
                        "hiqlite placeholders must use canonical $N spelling; found ${token}"
                    )));
                }
                let ordinal = token
                    .parse::<u32>()
                    .map_err(|error| StoreError::Database(error.to_string()))?;
                if ordinal == next {
                    next += 1;
                } else if ordinal >= next || ordinal == 0 {
                    return Err(StoreError::Database(format!(
                        "hiqlite placeholders must first appear in order; expected ${next}, found ${ordinal}"
                    )));
                }
            }
            b'$' | b'?' | b':' | b'@' => {
                return Err(StoreError::Database(format!(
                    "hiqlite statements may only use canonical $N placeholders; found {:?}",
                    bytes[index] as char
                )));
            }
            _ => index += 1,
        }
    }
    Ok(())
}

pub(super) fn database_error(error: impl std::fmt::Display) -> StoreError {
    StoreError::Database(error.to_string())
}

pub(super) async fn timeout_store<T, E>(
    operation: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, StoreError>
where
    E: std::fmt::Display,
{
    tokio::time::timeout(STORE_TIMEOUT, operation)
        .await
        .map_err(|_| StoreError::Database(REPLICATED_STORE_TIMEOUT.to_owned()))?
        .map_err(database_error)
}

fn one_count(rows: Vec<CountRow>) -> Result<i64, StoreError> {
    if rows.len() == 1 {
        Ok(rows[0].count)
    } else {
        Err(StoreError::Database(format!(
            "count query returned {} rows",
            rows.len()
        )))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SchemaMigrationAction {
    Current,
    MigrateFrom(i64),
}

fn schema_migration_action(
    rows: &[CompatibilityRow],
    supported: ClusterCompatibility,
) -> Result<SchemaMigrationAction, StoreError> {
    let [meta] = rows else {
        return Err(StoreError::Migration(format!(
            "cluster compatibility metadata returned {} rows",
            rows.len()
        )));
    };
    if !supported.covers(meta.protocol_min, meta.protocol_max) {
        return Err(StoreError::Migration(
            supported.protocol_refusal(meta.protocol_min, meta.protocol_max),
        ));
    }
    match meta.schema_version {
        version
            if version == supported.schema_version
                || (supported.schema_version == AUTH_SCHEMA_VERSION
                    && version == AUTH_SCHEMA_BASELINE_VERSION) =>
        {
            Ok(SchemaMigrationAction::Current)
        }
        AUTH_SCHEMA_MIGRATION_SOURCE
        | BOOK_SCHEMA_MIGRATION_SOURCE
        | LEASE_SCHEMA_MIGRATION_SOURCE
        | PRETRANSCODE_SCHEMA_MIGRATION_SOURCE
        | MEDIA_SESSION_SCHEMA_MIGRATION_SOURCE
        | SHARED_CACHE_SCHEMA_MIGRATION_SOURCE
        | FRAGMENT_INDEX_SCHEMA_MIGRATION_SOURCE
        | ANALYSIS_REQUEST_SCHEMA_MIGRATION_SOURCE
        | TERMINAL_ACK_SCHEMA_MIGRATION_SOURCE
        | ANALYSIS_HISTORY_INDEX_SCHEMA_MIGRATION_SOURCE
        | TERMINAL_REASON_SCHEMA_MIGRATION_SOURCE
        | PUBLICATION_FENCE_SCHEMA_MIGRATION_SOURCE
        | PUBLICATION_CLAIM_SCHEMA_MIGRATION_SOURCE
        | DOLBY_VISION_COLUMNS_SCHEMA_MIGRATION_SOURCE
        | TIMELINE_ANNOTATIONS_SCHEMA_MIGRATION_SOURCE
        | TIMELINE_MANUAL_OVERRIDES_SCHEMA_MIGRATION_SOURCE
        | ANALYSIS_COMPONENT_SCHEMA_MIGRATION_SOURCE
        | STAGED_GENERATION_SCHEMA_MIGRATION_SOURCE
        | DV_CONVERSIONS_SCHEMA_MIGRATION_SOURCE
        | DV_RECOVERY_GUARDS_SCHEMA_MIGRATION_SOURCE
        | ATTEMPT_ERRORS_SCHEMA_MIGRATION_SOURCE
        | REQUEST_IDENTITY_SCHEMA_MIGRATION_SOURCE
        | DESIRED_SELECTION_SCHEMA_MIGRATION_SOURCE
        | POINTER_DESIRED_FENCE_SCHEMA_MIGRATION_SOURCE
        | ANALYSIS_TERMINAL_IDENTITY_INDEX_SCHEMA_MIGRATION_SOURCE
        | DRAIN_DEADLINE_SCHEMA_MIGRATION_SOURCE
        | PRODUCER_RECOVERY_SCHEMA_MIGRATION_SOURCE
        | RECOVERY_EPOCH_SCHEMA_MIGRATION_SOURCE
        | OFFLINE_RECOVERY_CLAIM_SCHEMA_MIGRATION_SOURCE
        | LIBRARY_CHANNELS_SCHEMA_MIGRATION_SOURCE
        | LIBRARY_CHANNEL_BUILD_STATE_SCHEMA_MIGRATION_SOURCE
        | DVR_SCHEMA_MIGRATION_SOURCE
        | DVR_SCHEMA_VERSION
        | DVR_EVENT_SCHEMA_MIGRATION_SOURCE
        | VIDEO_CODEC_TAG_SCHEMA_MIGRATION_SOURCE
        | VIDEO_CODEC_TAG_SCHEMA_VERSION
        | CONTENT_ANALYSIS_REPAIR_SCHEMA_MIGRATION_SOURCE
        | FIELD_ORDER_SCHEMA_MIGRATION_SOURCE
        | LUMINANCE_SCHEMA_MIGRATION_SOURCE
        | DOWNLOADED_SUBTITLES_SCHEMA_MIGRATION_SOURCE
        | FILE_GRANTS_SCHEMA_MIGRATION_SOURCE
        | SUBTITLE_SOURCE_SCHEMA_MIGRATION_SOURCE
        | ITEM_READ_INDEXES_SCHEMA_MIGRATION_SOURCE
        | BACKGROUND_JOBS_SCHEMA_MIGRATION_SOURCE
        | LIBRARY_JOBS_SCHEMA_MIGRATION_SOURCE
        | LIBRARY_REQUESTS_SCHEMA_MIGRATION_SOURCE
        | JOB_RESOURCES_SCHEMA_MIGRATION_SOURCE
        | PROVIDER_BUDGET_SCHEMA_MIGRATION_SOURCE
        | SUBTITLE_JOBS_SCHEMA_MIGRATION_SOURCE
        | ARTWORK_JOBS_SCHEMA_MIGRATION_SOURCE
        | TRANSCODE_COPIES_SCHEMA_MIGRATION_SOURCE
        | PREDICTIONS_SCHEMA_MIGRATION_SOURCE
        | EMBEDDINGS_SCHEMA_MIGRATION_SOURCE
        | PROBE_JOBS_SCHEMA_MIGRATION_SOURCE
        | INTEGRITY_JOBS_SCHEMA_MIGRATION_SOURCE
        | LIVE_TV_RESOURCE_SCHEMA_MIGRATION_SOURCE
        | SUBTITLE_RECONCILE_SCHEMA_MIGRATION_SOURCE
        | JOB_RETENTION_SCHEMA_MIGRATION_SOURCE
        | RECEIPT_PRESSURE_SCHEMA_MIGRATION_SOURCE
        | VIEWER_ANALYSIS_SCHEMA_MIGRATION_SOURCE
        | ANALYSIS_RESULT_LOOKUP_SCHEMA_MIGRATION_SOURCE
        | PREPARATION_INDEX_SCHEMA_MIGRATION_SOURCE
        | DV_REQUEST_PROVENANCE_SCHEMA_MIGRATION_SOURCE
        | PLAYBACK_INPUT_SCHEMA_MIGRATION_SOURCE
        | OFFLINE_AUDIO_SCHEMA_MIGRATION_SOURCE
        | COPY_OUTPUT_SCHEMA_MIGRATION_SOURCE
        | CANDIDATE_RECOVERY_SCHEMA_MIGRATION_SOURCE
        | ENCODED_OUTPUT_SCHEMA_MIGRATION_SOURCE
        | JELLYFIN_IDENTITY_SCHEMA_MIGRATION_SOURCE
        | JELLYFIN_LOGIN_SCHEMA_MIGRATION_SOURCE
        | JELLYFIN_PLAY_SCHEMA_MIGRATION_SOURCE
        | JELLYFIN_WATCH_SCHEMA_MIGRATION_SOURCE
        | QUALITY_CANCELLATION_SCHEMA_MIGRATION_SOURCE
        | QUALITY_LEDGER_SCHEMA_MIGRATION_SOURCE
        | SHARING_SCHEMA_MIGRATION_SOURCE
        | SHARING_SCHEMA_VERSION => Ok(SchemaMigrationAction::MigrateFrom(meta.schema_version)),
        version => Err(StoreError::Migration(format!(
            "cluster schema {version} cannot migrate to voter schema {}",
            supported.schema_version
        ))),
    }
}

fn verify_compatibility_rows(
    rows: Vec<CompatibilityRow>,
    supported: ClusterCompatibility,
) -> Result<(), StoreError> {
    let [meta] = rows.as_slice() else {
        return Err(StoreError::Migration(format!(
            "cluster compatibility metadata returned {} rows",
            rows.len()
        )));
    };
    if meta.schema_version != supported.schema_version
        && !(supported.schema_version == AUTH_SCHEMA_VERSION
            && matches!(
                meta.schema_version,
                AUTH_SCHEMA_BASELINE_VERSION | SHARING_SCHEMA_VERSION
            ))
    {
        return Err(StoreError::Migration(format!(
            "cluster schema {} is incompatible with voter schema {}",
            meta.schema_version, supported.schema_version
        )));
    }
    if !supported.covers(meta.protocol_min, meta.protocol_max) {
        return Err(StoreError::Migration(
            supported.protocol_refusal(meta.protocol_min, meta.protocol_max),
        ));
    }
    Ok(())
}

#[derive(Serialize)]
struct AuthStoreDump {
    catalog_digest: String,
    durable_digest: String,
    cluster_meta: Vec<ClusterMetaDumpRow>,
    settings: Vec<SettingDumpRow>,
    users: Vec<UserDumpRow>,
    tokens: Vec<TokenDumpRow>,
    api_keys: Vec<ApiKeyDumpRow>,
    job_leases: Vec<JobLeaseDumpRow>,
    media_session_requests: Vec<MediaSessionRequestDumpRow>,
    library_channel_session_recipes: Vec<LibraryChannelSessionRecipeDumpRow>,
    media_playback_pointers: Vec<MediaPlaybackPointerDumpRow>,
    media_sessions: Vec<MediaSessionDumpRow>,
    continuous_quality_ledgers: Vec<QualityLedgerDumpRow>,
    quality_preparation_owners: Vec<QualityPreparationOwnerDumpRow>,
    quality_cancellation_receipts: Vec<QualityCancellationDumpRow>,
    media_session_terminal_acks: Vec<MediaSessionTerminalAckDumpRow>,
    media_session_preparations: Vec<MediaSessionPreparationDumpRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CompatibilityRow {
    schema_version: i64,
    protocol_min: i64,
    protocol_max: i64,
}

struct CustodyMigrationSnapshot {
    compatibility: CompatibilityRow,
    absent: i64,
    exact: i64,
}
impl From<&mut Row<'_>> for CustodyMigrationSnapshot {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            compatibility: CompatibilityRow::from(&mut *row),
            absent: row.get("absent"),
            exact: row.get("exact"),
        }
    }
}
fn custody_snapshot_settled(snapshot: &CustodyMigrationSnapshot) -> Result<bool, StoreError> {
    verify_compatibility_rows(
        vec![snapshot.compatibility.clone()],
        ClusterCompatibility::CURRENT,
    )?;
    match (snapshot.compatibility.schema_version, snapshot.absent, snapshot.exact) {
        (SHARING_SCHEMA_VERSION, 1, 0) => Ok(false),
        (AUTH_SCHEMA_BASELINE_VERSION | AUTH_SCHEMA_VERSION, 0, 1) => Ok(true),
        _ => Err(StoreError::Migration("custody migration requires its exact predecessor or a supported exact completed layout".into())),
    }
}

struct LineageReadRow {
    compatibility: CompatibilityRow,
    fingerprint: String,
}

struct LineageSnapshot {
    compatibility: CompatibilityRow,
    objects: Vec<super::schema_lineage::SchemaObject>,
    fingerprint: String,
}

impl LineageSnapshot {
    fn confirms_bridge(
        &self,
        previous: &CompatibilityRow,
        expected: &str,
        objects: &[super::schema_lineage::SchemaObject],
        plan: &[String],
    ) -> bool {
        // The winner can leave v73 before the losing caller rereads. The
        // intervening migrations leave the bridge witnesses unchanged.
        let version = self.compatibility.schema_version;
        if !(BRIDGED_LINEAGE_SCHEMA_VERSION..=AUTH_SCHEMA_VERSION).contains(&version)
            || self.compatibility.protocol_min != previous.protocol_min
            || self.compatibility.protocol_max != previous.protocol_max
        {
            return false;
        }
        if self.fingerprint == expected {
            return true;
        }
        // Only the current-schema installer can extend the witnessed tables.
        // Derive the exact installed spelling from our own verified plan.
        matches!(version, AUTH_SCHEMA_BASELINE_VERSION | AUTH_SCHEMA_VERSION)
            && super::schema_lineage::installed_bridge_fingerprint(objects, plan)
                .is_ok_and(|installed| self.fingerprint == installed)
    }
}

impl From<&mut Row<'_>> for LineageReadRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            compatibility: CompatibilityRow {
                schema_version: row.get("schema_version"),
                protocol_min: row.get("protocol_min"),
                protocol_max: row.get("protocol_max"),
            },
            fingerprint: row.get("fingerprint"),
        }
    }
}

impl From<&mut Row<'_>> for super::schema_lineage::SchemaObject {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            kind: row.get("kind"),
            name: row.get("name"),
            sql: row.get("sql"),
        }
    }
}

impl From<&mut Row<'_>> for CompatibilityRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            schema_version: row.get("schema_version"),
            protocol_min: row.get("protocol_min"),
            protocol_max: row.get("protocol_max"),
        }
    }
}

struct PingRow {
    healthy: i64,
}

impl From<&mut Row<'_>> for PingRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            healthy: row.get("healthy"),
        }
    }
}

struct CountRow {
    count: i64,
}

/// One `id` column. Existence is the whole answer the sweep needs, but the
/// column still has to be decoded for the row to be built.
struct IdRow {
    #[allow(dead_code)]
    id: i64,
}

impl<'a> From<&'a mut hiqlite::Row<'_>> for IdRow {
    fn from(row: &'a mut hiqlite::Row<'_>) -> IdRow {
        IdRow { id: row.get("id") }
    }
}

struct PrometheusStoreRow {
    libraries: i64,
    users: i64,
    queued: i64,
    preparing: i64,
    ready: i64,
    failed: i64,
    queued_bytes: i64,
    preparing_bytes: i64,
    ready_bytes: i64,
    failed_bytes: i64,
    active_leases: i64,
    pinned_bytes: i64,
    outbox_pending: i64,
    outbox_ok: i64,
    outbox_failed: i64,
    analysis_queue_json: String,
    analysis_marker_json: String,
    analysis_lifecycle_json: String,
    analysis_ready_24h: i64,
    analysis_attempt_limit_24h: i64,
    analysis_claimed_24h: i64,
    analysis_claimable: i64,
    analysis_running_past_lease: i64,
    analysis_last_ready_at_ms: i64,
    background_jobs_json: String,
    analysis_waiting: i64,
    analysis_incompatible: i64,
    analysis_eligible_requests: i64,
    analysis_oldest_queued_at_ms: i64,
    analysis_failed_code_json: String,
}

impl From<&mut Row<'_>> for PrometheusStoreRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            libraries: row.get("libraries"),
            users: row.get("users"),
            queued: row.get("queued"),
            preparing: row.get("preparing"),
            ready: row.get("ready"),
            failed: row.get("failed"),
            queued_bytes: row.get("queued_bytes"),
            preparing_bytes: row.get("preparing_bytes"),
            ready_bytes: row.get("ready_bytes"),
            failed_bytes: row.get("failed_bytes"),
            active_leases: row.get("active_leases"),
            pinned_bytes: row.get("pinned_bytes"),
            outbox_pending: row.get("outbox_pending"),
            outbox_ok: row.get("outbox_ok"),
            outbox_failed: row.get("outbox_failed"),
            analysis_queue_json: row.get("analysis_queue_json"),
            analysis_marker_json: row.get("analysis_marker_json"),
            analysis_lifecycle_json: row.get("analysis_lifecycle_json"),
            analysis_ready_24h: row.get("analysis_ready_24h"),
            analysis_attempt_limit_24h: row.get("analysis_attempt_limit_24h"),
            analysis_claimed_24h: row.get("analysis_claimed_24h"),
            analysis_claimable: row.get("analysis_claimable"),
            analysis_running_past_lease: row.get("analysis_running_past_lease"),
            analysis_last_ready_at_ms: row.get("analysis_last_ready_at_ms"),
            background_jobs_json: row.get("background_jobs_json"),
            analysis_waiting: row.get("analysis_waiting"),
            analysis_incompatible: row.get("analysis_incompatible"),
            analysis_eligible_requests: row.get("analysis_eligible_requests"),
            analysis_oldest_queued_at_ms: row.get("analysis_oldest_queued_at_ms"),
            analysis_failed_code_json: row.get("analysis_failed_code_json"),
        }
    }
}

impl TryFrom<PrometheusStoreRow> for PrometheusStoreSnapshot {
    type Error = StoreError;
    fn try_from(row: PrometheusStoreRow) -> Result<Self, Self::Error> {
        Ok(Self {
            background_jobs: super::background_jobs_observation::background_job_metrics(
                &row.background_jobs_json,
            )?,
            libraries: row.libraries,
            users: row.users,
            offline: OfflinePackageStats {
                queued: row.queued,
                preparing: row.preparing,
                ready: row.ready,
                failed: row.failed,
                queued_bytes: row.queued_bytes,
                preparing_bytes: row.preparing_bytes,
                ready_bytes: row.ready_bytes,
                failed_bytes: row.failed_bytes,
                active_leases: row.active_leases,
                pinned_bytes: row.pinned_bytes,
            },
            watched_outbox: (row.outbox_pending, row.outbox_ok, row.outbox_failed),
            analysis: super::analysis_store_metrics(
                &row.analysis_queue_json,
                &row.analysis_marker_json,
                &row.analysis_lifecycle_json,
                &row.analysis_failed_code_json,
                super::AnalysisQueueHealth::with_requests(
                    [
                        row.analysis_ready_24h,
                        row.analysis_attempt_limit_24h,
                        row.analysis_claimed_24h,
                        row.analysis_claimable,
                        row.analysis_running_past_lease,
                        row.analysis_last_ready_at_ms,
                    ],
                    [
                        row.analysis_waiting,
                        row.analysis_incompatible,
                        row.analysis_eligible_requests,
                        row.analysis_oldest_queued_at_ms,
                    ],
                ),
            ),
        })
    }
}

impl From<&mut Row<'_>> for CountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            count: row.get("count"),
        }
    }
}

struct SettingValueRow {
    value: String,
}

impl From<&mut Row<'_>> for SettingValueRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            value: row.get("value"),
        }
    }
}

struct ResourceCapacityRow {
    values: String,
    catalog: String,
    marker: Option<String>,
}

impl From<&mut Row<'_>> for ResourceCapacityRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            values: row.get("planning_settings"),
            catalog: row.get("planning_capacity_catalog"),
            marker: row.get("planning_capacity_marker"),
        }
    }
}

struct SettingEntryRow {
    key: String,
    value: String,
}

impl From<&mut Row<'_>> for SettingEntryRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            key: row.get("key"),
            value: row.get("value"),
        }
    }
}

struct UserRow {
    id: i64,
    username: String,
    password_hash: String,
    is_admin: bool,
    created_at: i64,
}

struct TokenUserRow {
    user: UserRow,
    last_seen_at: i64,
    expiry: Option<crate::auth::TokenIdlePolicy>,
}

struct DeviceCapsCurrentRow {
    caps: String,
}

impl From<&mut Row<'_>> for DeviceCapsCurrentRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            caps: row.get("caps"),
        }
    }
}

struct DeviceCapsListRow(super::playback_device_caps::ListedDeviceCaps);

impl From<&mut Row<'_>> for DeviceCapsListRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self(super::playback_device_caps::ListedDeviceCaps {
            record: PlaybackDeviceCaps {
                token_prefix: row.get("token_prefix"),
                device: row.get("device"),
                user_id: row.get("user_id"),
                username: row.get("username"),
                last_seen_at: row.get("last_seen_at"),
                caps: row.get("caps"),
                updated_at: row.get("updated_at"),
            },
            expiry_enabled: row.get("expiry_enabled"),
            idle_days: row.get("idle_days"),
            expiry_since: row.get("expiry_since"),
        })
    }
}

struct TokenSummaryRow {
    token_hash_prefix: String,
    device: Option<String>,
    created_at: i64,
    last_seen_at: i64,
}

impl From<&mut Row<'_>> for TokenSummaryRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            token_hash_prefix: row.get("token_hash_prefix"),
            device: row.get("device"),
            created_at: row.get("created_at"),
            last_seen_at: row.get("last_seen_at"),
        }
    }
}

impl From<TokenSummaryRow> for TokenSummary {
    fn from(row: TokenSummaryRow) -> Self {
        Self {
            token_hash_prefix: row.token_hash_prefix,
            device: bounded_device_label(row.device),
            created_at: row.created_at,
            last_seen_at: row.last_seen_at,
        }
    }
}

impl From<&mut Row<'_>> for TokenUserRow {
    fn from(row: &mut Row<'_>) -> Self {
        let last_seen_at = row.get("last_seen_at");
        let enabled: Option<String> = row.get("expiry_enabled");
        let idle_days: Option<String> = row.get("expiry_idle_days");
        let since: Option<String> = row.get("expiry_since");
        Self {
            user: UserRow::from(&mut *row),
            last_seen_at,
            expiry: crate::auth::TokenIdlePolicy::from_settings(
                enabled.as_deref(),
                idle_days.as_deref(),
                since.as_deref(),
            ),
        }
    }
}

struct ActivityTimestampRow {
    last_activity_at: Option<i64>,
}

impl From<&mut Row<'_>> for ActivityTimestampRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            last_activity_at: row.get("last_activity_at"),
        }
    }
}

impl From<&mut Row<'_>> for UserRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            username: row.get("username"),
            password_hash: row.get("password_hash"),
            is_admin: row.get::<i64>("is_admin") != 0,
            created_at: row.get("created_at"),
        }
    }
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id,
            username: row.username,
            password_hash: row.password_hash,
            is_admin: row.is_admin,
            created_at: row.created_at,
        }
    }
}

struct ApiKeyRow {
    id: i64,
    name: String,
    key_hash: String,
    scopes: String,
    created_at: i64,
    last_used_at: Option<i64>,
    disabled: bool,
}

impl From<&mut Row<'_>> for ApiKeyRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            id: row.get("id"),
            name: row.get("name"),
            key_hash: row.get("key_hash"),
            scopes: row.get("scopes"),
            created_at: row.get("created_at"),
            last_used_at: row.get("last_used_at"),
            disabled: row.get::<i64>("disabled") != 0,
        }
    }
}

impl From<ApiKeyRow> for ApiKey {
    fn from(row: ApiKeyRow) -> Self {
        Self {
            id: row.id,
            name: row.name,
            key_hash: row.key_hash,
            // Corrupt scope data must fail closed, as in the SQLite backend.
            scopes: serde_json::from_str(&row.scopes).unwrap_or_default(),
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            disabled: row.disabled,
        }
    }
}

macro_rules! dump_row {
    ($name:ident { $($field:ident : $ty:ty),+ $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        struct $name { $( $field: $ty ),+ }

        impl From<&mut Row<'_>> for $name {
            fn from(row: &mut Row<'_>) -> Self {
                Self { $( $field: row.get(stringify!($field)) ),+ }
            }
        }
    };
}

dump_row!(ClusterMetaDumpRow {
    singleton: i64,
    schema_version: i64,
    protocol_min: i64,
    protocol_max: i64,
    migrated_at: i64,
});
dump_row!(SettingDumpRow {
    key: String,
    value: String,
    updated_at: i64,
});
dump_row!(UserDumpRow {
    id: i64,
    username: String,
    password_hash: String,
    is_admin: i64,
    created_at: i64,
});
dump_row!(TokenDumpRow {
    token_hash: String,
    user_id: i64,
    device: Option<String>,
    created_at: i64,
    last_seen_at: i64,
});
dump_row!(ApiKeyDumpRow {
    id: i64,
    name: String,
    key_hash: String,
    scopes: String,
    created_at: i64,
    last_used_at: Option<i64>,
    disabled: i64,
});
dump_row!(JobLeaseDumpRow {
    resource: String,
    owner_node_id: String,
    fence: i64,
    revision: i64,
    expires_at_ms: i64,
    updated_at_ms: i64,
});
dump_row!(MediaSessionRequestDumpRow {
    user_id: Option<i64>,
    request_id: String,
    request_fingerprint: String,
    playback_id: String,
    state: String,
    claim_expires_at_ms: i64,
    incarnation_id: String,
    owner_node_id: Option<String>,
    response_json: Option<String>,
    updated_at_ms: i64,
});
dump_row!(LibraryChannelSessionRecipeDumpRow {
    user_id: i64,
    request_id: String,
    incarnation_id: String,
    recipe_json: String,
    created_at_ms: i64,
});
dump_row!(MediaPlaybackPointerDumpRow {
    user_id: Option<i64>,
    playback_id: String,
    current_incarnation_id: String,
    updated_at_ms: i64,
});
dump_row!(MediaSessionDumpRow {
    incarnation_id: String,
    session_id: String,
    user_id: Option<i64>,
    playback_id: String,
    request_fingerprint: String,
    owner_node_id: String,
    owner_epoch: i64,
    lease_expires_at_ms: i64,
    state: String,
    terminal_reason: Option<String>,
    publication_ready_at_ms: i64,
    recipe_json: String,
    response_json: String,
    produced_playable_through_ms: i64,
    fetched_through_ms: i64,
    media_origin_ms: i64,
    media_sequence: i64,
    discontinuity_sequence: i64,
    updated_at_ms: i64,
});
dump_row!(MediaSessionPreparationDumpRow {
    user_id: Option<i64>,
    playback_id: String,
    staged_incarnation_id: String,
    expected_predecessor_incarnation_id: String,
    deadline_ms: i64,
    created_at_ms: i64,
    updated_at_ms: i64,
});
dump_row!(QualityLedgerDumpRow {
    generation: String,
    owner_node_id: String,
    owner_epoch: i64,
    revision: i64,
    attachment_id: String,
    ledger_json: String,
    updated_at_ms: i64,
});

dump_row!(QualityPreparationOwnerDumpRow {
    staged_incarnation_id: String,
    cancellation_key: String
});
dump_row!(QualityCancellationDumpRow {
    receipt_key: String,
    generation: String,
    session_id: String,
    owner_node_id: String,
    owner_epoch: i64,
    client_instance_id: String,
    lifetime_id: String,
    recipe_revision: i64,
    accepted_sequence: i64,
    state: String,
    created_at_ms: i64,
    updated_at_ms: i64,
});
dump_row!(MediaSessionTerminalAckDumpRow {
    incarnation_id: String,
    session_id: String,
    owner_node_id: String,
    owner_epoch: i64,
    client_instance_id: String,
    sequence: i64,
    request_fingerprint: String,
    response_json: String,
    expires_at_ms: i64,
    updated_at_ms: i64,
});

fn sharing_lineage_is_ambiguous(version: i64, sharing_objects: i64) -> bool {
    version < SHARING_SCHEMA_VERSION && sharing_objects > 0
}

struct RemoteShapeRow {
    name: String,
    sql: String,
}

/// A catalogue row beside its extension's marker, read in one statement.
struct MarkedShapeRow {
    name: String,
    sql: String,
    marker: i64,
}

impl From<&mut Row<'_>> for MarkedShapeRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            name: row.get("name"),
            sql: row.get("sql"),
            marker: row.get("marker"),
        }
    }
}

fn baseline_sharing_statements(schema: &str) -> Vec<&str> {
    let bytes = schema.as_bytes();
    let (mut start, mut index, mut quoted, mut comment) = (0, 0, None, false);
    let mut statements = Vec::new();
    while index < bytes.len() {
        let byte = bytes[index];
        if comment {
            comment = byte != b'\n';
        } else if let Some(quote) = quoted {
            if byte == quote {
                if bytes.get(index + 1) == Some(&quote) {
                    index += 1;
                } else {
                    quoted = None;
                }
            }
        } else if byte == b'-' && bytes.get(index + 1) == Some(&b'-') {
            comment = true;
            index += 1;
        } else if matches!(byte, b'\'' | b'"') {
            quoted = Some(byte);
        } else if byte == b';' {
            statements.push(&schema[start..index]);
            start = index + 1;
        }
        index += 1;
    }
    statements.push(&schema[start..]);
    statements
}
impl From<&mut Row<'_>> for RemoteShapeRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            name: row.get("name"),
            sql: row.get("sql"),
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod custody_settlement_tests;
