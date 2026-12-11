use std::path::PathBuf;

use thiserror::Error;

/// Errors from the storage layer.
///
/// Deliberately backend-agnostic: callers must not be able to tell whether
/// SQLite or a raft cluster produced the failure.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(String),

    #[error("schema migration failed: {0}")]
    Migration(String),

    /// A join was refused by the cluster's own rules, with nothing wrong
    /// anywhere. Distinct from [`StoreError::Migration`] because that variant
    /// prefixes its payload with "schema migration failed" — and telling an
    /// operator that "the learner protocol is not active" is a migration
    /// failure sends them to look at the wrong thing entirely.
    #[error("the cluster refused this join: {0}")]
    JoinRefused(String),

    #[error("storage task failed: {0}")]
    Task(String),

    #[error("{0}")]
    AnalysisAdmission(AnalysisAdmissionRefusal),

    #[error("cluster identity error: {0}")]
    Identity(String),

    /// A durable write was handed credential material it may not persist.
    /// Separate from `Database` because nothing is wrong with the database:
    /// the store refused the value on purpose. See `secrets` and
    /// CLUSTERING-PLAN.md §3.2.
    #[error("credential error: {0}")]
    Credential(String),

    /// A durable mutation presented a lease token that is no longer current.
    /// Backends return this rather than silently dropping a stale publication.
    #[error("lease fence rejected for {resource} owned by {owner_node_id} at fence {fence}")]
    FenceRejected {
        resource: String,
        owner_node_id: String,
        fence: u64,
    },
}

/// Reason an exact analysis enqueue could neither insert nor join a request.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum AnalysisAdmissionRefusal {
    #[error("the analysis source size or modification time changed, or the file was removed")]
    SourceChanged,
    #[error("the prediction no longer authorizes this analysis request")]
    PredictionExpired,
    #[error("the runnable analysis queue is full for this priority")]
    QueueFull,
    #[error("the analysis backlog has reached its hard bound for this priority")]
    BacklogFull,
    #[error("the admitted analysis request or its source changed before it could be returned")]
    StateChanged,
    #[error("no matching analysis generation is available to join")]
    GenerationConflict,
    /// The analysis group, or all background work, is draining: queued work
    /// continues and new requests are declined. A viewer's is never declined.
    #[error("Analysis is draining: queued work continues, new requests are declined")]
    Draining,
}

/// What a replicated Store call answers when its bounded per-attempt wait for
/// consensus expires. The request may still commit after the answer, so for a
/// write this is "outcome unknown", never "refused".
pub const REPLICATED_STORE_TIMEOUT: &str = "replicated store operation timed out";

impl StoreError {
    /// A replicated call that timed out without an answer: a write may have
    /// committed behind it. Callers holding an exact-identity, replay-safe
    /// write resolve it by replaying under current authority; nothing else is
    /// commit-unknown (refusals and real database faults stay what they are).
    pub fn is_commit_unknown(&self) -> bool {
        matches!(self, Self::Database(message) if message == REPLICATED_STORE_TIMEOUT)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(err: rusqlite::Error) -> Self {
        StoreError::Database(err.to_string())
    }
}

/// Errors from media inspection.
#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("could not run ffprobe: {0}")]
    Spawn(String),

    /// The process did not complete its bounded inspection. Unlike a media
    /// refusal, this can recover when a mount or host does, so scans retain the
    /// file as unprobed and try it again.
    #[error("ffprobe did not finish for {path}: {reason}")]
    Transient { path: String, reason: String },

    /// `reason` is ffprobe's own stderr — "Permission denied", "Invalid data
    /// found when processing input". Without it the operator gets an exit code
    /// and has to rerun the command by hand to learn whether the file is
    /// corrupt or merely unreadable, which have opposite fixes.
    #[error("ffprobe failed for {path}: {reason} (exit {code:?})")]
    Failed {
        path: String,
        code: Option<i32>,
        reason: String,
    },

    #[error("could not parse ffprobe output: {0}")]
    Parse(String),
}

impl ProbeError {
    /// Whether this failure is ffprobe's own verdict on the file — it ran to
    /// completion on this host and refused the input, or answered something
    /// unparseable for it — as opposed to the tool or the host failing to do
    /// the read at all (`Spawn`: not found, not executable, exit 126/127;
    /// `Transient`: timed out, cancelled, killed by a signal). Only a verdict
    /// says anything about the file; the others say the read did not happen.
    pub fn is_file_verdict(&self) -> bool {
        matches!(self, Self::Failed { .. } | Self::Parse(_))
    }
}

/// Errors from password hashing / token generation.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("random source failed: {0}")]
    Rng(String),

    #[error("hashing failed: {0}")]
    Hash(String),
}

/// Errors from metadata providers.
#[derive(Debug, Error)]
pub enum MetadataError {
    #[error("http error: {0}")]
    Http(String),

    #[error("provider request timed out: {0}")]
    Timeout(String),

    #[error("provider response exceeded its body limit of {0} bytes")]
    BodyBound(u64),

    #[error("provider returned status {0}")]
    Status(u16),

    #[error("could not parse provider response: {0}")]
    Parse(String),

    #[error("no metadata provider configured")]
    NotConfigured,

    /// Not sent: an earlier call to the same provider host in this pass ended
    /// in a transport failure after its own retries, so the pass stopped
    /// asking (see `metadata::HostHealth`). Says nothing about the title; the
    /// next pass asks again.
    #[error("the provider could not be reached earlier in this pass; not asked again until the next one")]
    Unavailable,
}

/// Errors while loading configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read config file {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid config file {path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },

    #[error("invalid value in ${var}: {message}")]
    Env { var: String, message: String },

    #[error("invalid configuration value `{key}`: {message}")]
    Value { key: String, message: String },
}
