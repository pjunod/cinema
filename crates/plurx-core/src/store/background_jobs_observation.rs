//! Bounded operator observations. Ownership tokens and payloads remain private
//! to execution paths; these records can be shown without exposing source paths.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobCount {
    pub kind: String,
    pub state: String,
    pub count: i64,
    /// Rows in this state whose execution lease has elapsed at observation time.
    #[serde(default)]
    pub expired_leases: i64,
    pub oldest_age_ms: i64,
    /// Manual library work due for dispatch for at least five minutes.
    #[serde(default)]
    pub overdue_manual: i64,
}

pub const JOB_PROCESSING_WINDOW_MS: i64 = 5 * 60 * 1000;

/// Completed worker attempts still present in the observation window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeJobCompletions {
    pub node_id: String,
    pub succeeded: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobAttemptObservation {
    pub fence: i64,
    pub node_id: String,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub outcome: Option<String>,
    pub error_code: Option<String>,
}

/// A source lease: one reader, on one node. Paths and ownership tokens stay private; a
/// phase timestamp is reported only for analysis, where it is recorded apart
/// from lease renewal. `None` means useful progress is not observable here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceIoHolder {
    #[serde(default = "source_occupancy_default")]
    pub active_occupancy: bool,
    pub origin_node_id: Option<String>,
    pub origin_job_kind: Option<String>,
    pub origin_job_state: Option<String>,
    pub resource_key: String,
    pub work_id: String,
    pub kind: String,
    pub priority: String,
    pub started_at_ms: i64,
    pub lease_expires_at_ms: i64,
    pub phase: Option<String>,
    pub last_phase_at_ms: Option<i64>,
    /// What this lease is charged against: `root` (its canonical root),
    /// `domain` (its mapped storage domain), `unrooted` (the node-local
    /// fallback), or `none` (playback, paused, or past its grace).
    #[serde(default)]
    pub counts_against: Option<String>,
    /// The lease serves live demand, so it may take its resource's reserved live slot.
    #[serde(default)]
    pub live_demand: bool,
    #[serde(default)]
    pub lease_id: Option<String>,
}

fn source_occupancy_default() -> bool {
    true
}
/// Every source lease and stored key. `{live}` and `{counted}` are the claim's
/// own terms (`source_leases::{live, counted}`) over the alias `held`.
pub(super) fn source_io_holders_sql() -> String {
    SOURCE_IO_HOLDERS_SQL
        .replace(
            "{live}",
            &super::source_leases::live("json_extract($1,'$.now_ms')"),
        )
        .replace(
            "{counted}",
            &super::source_leases::counted("json_extract($1,'$.now_ms')"),
        )
}
const SOURCE_IO_HOLDERS_SQL: &str = r#"
SELECT json_object('resource_key', resource_key, 'work_id', work_id,
    'kind', kind, 'priority', priority, 'started_at_ms', started_at_ms,
    'origin_node_id',origin_node_id,'origin_job_kind',origin_job_kind,'origin_job_state',origin_job_state,
    'lease_expires_at_ms', lease_expires_at_ms, 'phase', phase,
    'last_phase_at_ms', last_phase_at_ms, 'active_occupancy',json(CASE WHEN active_occupancy=1 THEN 'true' ELSE 'false' END),
    'counts_against', counts_against, 'live_demand', json(CASE WHEN live_demand=1 THEN 'true' ELSE 'false' END),
    'lease_id', lease_id) AS result_json
FROM (
  -- One row per source lease and stored key: who holds which source
  -- capacity on which node, and why.
  SELECT key.value AS resource_key, held.lease_id,
    CASE held.owner_kind WHEN 'playback' THEN held.lease_id ELSE held.work_id END AS work_id,
    CASE held.owner_kind WHEN 'playback' THEN 'foreground_source' WHEN 'job' THEN COALESCE(job.kind,json_extract(held.owner_json,'$.job_kind'))
      WHEN 'analysis' THEN 'analysis_source' ELSE 'background_source' END AS kind,
    CASE WHEN held.owner_kind='playback' THEN 'foreground' WHEN {live} THEN 'viewer' ELSE 'maintenance' END AS priority,
    CASE WHEN held.owner_kind='playback' THEN 0 WHEN {live} THEN 1 ELSE 0 END AS live_demand,
    COALESCE(attempt.started_at_ms, analysis_attempt.started_at_ms, held.started_at_ms) AS started_at_ms,
    held.expires_at_ms AS lease_expires_at_ms,
    CASE WHEN held.owner_kind='lease' AND held.phase='paused' THEN 'idle_read'
      WHEN held.phase='paused' THEN 'source_paused'
      WHEN held.expires_at_ms<=json_extract($1,'$.now_ms') THEN 'cleanup_pending'
      WHEN held.owner_kind='playback' THEN held.phase
      WHEN held.owner_kind='analysis' THEN analysis_attempt.phase
      WHEN held.owner_kind='lease' THEN 'read_attestation' WHEN held.owner_kind='offline' THEN 'offline_source'
      ELSE NULL END AS phase,
    CASE WHEN held.owner_kind='analysis' THEN analysis_attempt.phase_updated_at_ms ELSE held.renewed_at_ms END AS last_phase_at_ms,
    CASE WHEN held.owner_kind='playback' THEN
        CASE WHEN held.phase IN ('source_idle','sharing') AND json_extract(held.projection_json,'$.source_quiescent')=1 THEN 0 ELSE 1 END
      WHEN {counted} THEN 1 ELSE 0 END AS active_occupancy,
    CASE WHEN held.owner_kind='playback' OR NOT {counted} THEN 'none' WHEN key.value='source_io' THEN 'unrooted' WHEN substr(key.value,1,15)='source_io:root/' THEN 'root' ELSE 'domain' END AS counts_against,
    held.node_id AS origin_node_id,
    CASE held.owner_kind WHEN 'job' THEN COALESCE(job.kind,json_extract(held.owner_json,'$.job_kind')) END AS origin_job_kind,
    job.state AS origin_job_state
  FROM source_leases held JOIN (SELECT lease_id,resource_key AS value FROM source_lease_effective_resources) key ON key.lease_id=held.lease_id
  LEFT JOIN background_jobs job ON held.owner_kind='job' AND job.id=held.work_id
  LEFT JOIN background_job_attempts attempt ON held.owner_kind='job' AND attempt.job_id=held.work_id AND attempt.fence=held.fence
  LEFT JOIN analysis_attempts analysis_attempt ON held.owner_kind='analysis' AND analysis_attempt.request_id=held.work_id
    AND analysis_attempt.claim_epoch=held.fence
  -- Every lease, including one past its grace that the sweep has not yet
  -- collected: it holds nothing, and its growing age shows the sweep stopped.
  WHERE key.value LIKE 'source_io%'
) ORDER BY origin_node_id,(active_occupancy=1 AND phase='cleanup_pending') DESC,(priority='foreground') DESC,started_at_ms,work_id LIMIT 128
"#;

pub(super) const COUNTS_SQL: &str = r#"
SELECT json_object('kind', kind, 'state', state, 'count', COUNT(*),
    'expired_leases', COUNT(CASE WHEN state IN ('running','cancelling') AND lease_expires_ms <= json_extract($1, '$.now_ms') THEN 1 END),
    'oldest_age_ms', MAX(0, json_extract($1, '$.now_ms') - MIN(created_at_ms)),
    'overdue_manual', COUNT(CASE WHEN state = 'queued' AND kind IN ('library_scan', 'metadata_refresh')
        AND not_before_ms <= json_extract($1, '$.manual_due_before_ms')
        AND EXISTS (
            SELECT 1 FROM background_job_waiters waiter
            JOIN background_library_requests intent ON intent.request_id = waiter.request_id
            WHERE waiter.job_id = job.id AND waiter.request_scope = 'library' AND waiter.state = 'pending'
              AND waiter.created_at_ms <= json_extract($1, '$.manual_due_before_ms')
              AND (json_extract(intent.input_json, '$.kind') = 'targeted'
                   OR json_extract(intent.input_json, '$.trigger') = 'manual'))
        THEN 1 END)) AS result_json
FROM background_jobs job GROUP BY kind, state ORDER BY kind, state LIMIT 128
"#;

pub(super) const NODE_COMPLETIONS_SQL: &str = r#"
SELECT json_object('node_id', owner_node_id, 'succeeded', SUM(outcome = 'succeeded'),
    'failed', SUM(outcome = 'failed')) AS result_json
FROM background_job_attempts
WHERE finished_at_ms > json_extract($1, '$.after_ms')
  AND finished_at_ms <= json_extract($1, '$.now_ms')
  AND outcome IN ('succeeded', 'failed')
GROUP BY owner_node_id ORDER BY owner_node_id
"#;

pub(super) const ATTEMPTS_SQL: &str = r#"
SELECT json_object('fence', fence, 'node_id', owner_node_id, 'started_at_ms', started_at_ms,
    'finished_at_ms', finished_at_ms, 'outcome', outcome, 'error_code', error_code) AS result_json
FROM background_job_attempts WHERE job_id = json_extract($1, '$.job_id') ORDER BY fence DESC LIMIT 16
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLabel {
    pub id: String,
    pub title: Option<String>,
    pub library: Option<String>,
}

// The artifact table has a STRICT TEXT primary key. Slice the candidate
// suffix as bytes in the database's encoding so the seek preserves NULs.
// Keep the full URI match as the final condition.
macro_rules! fragment_hydration_artifact_join {
    () => {
        r#"LEFT JOIN cluster_fragment_index_artifacts artifact ON job.kind = 'artifact_hydrate'
    AND artifact.cache_key = CAST(substr(CAST(json_extract(job.payload_json, '$.artifact_key') AS BLOB),
      length(CAST('fragment:' AS BLOB)) + 1) AS TEXT)
    AND 'fragment:' || artifact.cache_key = json_extract(job.payload_json, '$.artifact_key')"#
    };
}

pub(super) const LABELS_SQL: &str = concat!(
    r#"
SELECT json_object('id', job.id, 'title', item.title, 'library', library.name) AS result_json
FROM json_each($1, '$.ids') requested JOIN background_jobs job ON job.id = requested.value
"#,
    fragment_hydration_artifact_join!(),
    r#"
LEFT JOIN files file ON file.id = COALESCE(json_extract(job.payload_json, '$.file_id'), artifact.file_id)
LEFT JOIN items item ON item.id = file.item_id
LEFT JOIN libraries library ON library.id = COALESCE(item.library_id, json_extract(job.payload_json, '$.library_id'))
ORDER BY job.id
"#
);

/// Closed metric labels: persisted unknown kinds never become labels.
pub const JOB_METRIC_KINDS: [&str; 28] = [
    "transcode_prepare",
    "fragment_index_build",
    "artifact_hydrate",
    "subtitle_extract",
    "library_scan",
    "metadata_refresh",
    "artifact_verify",
    "artwork_derivative",
    "semantic_embedding",
    "media_probe",
    "copy_output_prepare",
    "encoded_output_prepare",
    "subtitle_transcribe",
    "subtitle_transcribe_managed",
    "subtitle_model_operation",
    "subtitle_translation_prepare",
    "subtitle_translation_range",
    "dv_title_scan",
    "subtitle_text_translate",
    "subtitle_text_model_operation",
    "subtitle_text_translate_artifact",
    "fragment_index_publish",
    "dv_refit",
    "split_true_hd_prepare",
    "dv_levels_scan",
    "audio_equivalence_scan",
    "audio_packet_prepare",
    "hdr10plus_generation",
];
pub const JOB_METRIC_STATES: [&str; 6] = [
    "queued",
    "running",
    "cancelling",
    "succeeded",
    "failed",
    "cancelled",
];
pub const JOB_METRIC_SLOTS: usize = JOB_METRIC_KINDS.len() * JOB_METRIC_STATES.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackgroundJobMetrics {
    pub counts: [i64; JOB_METRIC_SLOTS],
    pub oldest_age_seconds: [i64; JOB_METRIC_SLOTS],
    pub source_io_reservations: i64,
    pub source_recovery_pending: i64,
    pub legacy_pending: i64,
    /// This node's source leases by [`SOURCE_LEASE_KINDS`].
    pub source_leases: [i64; SOURCE_LEASE_KINDS.len()],
    /// Background source readers this node may run (its override or the default).
    pub source_readers_per_root: i64,
    /// 2 expanded (v1 objects still present for older binaries), 3 contracted.
    pub source_lease_schema_version: i64,
}
/// Lease holder kinds, in metric order.
pub const SOURCE_LEASE_KINDS: [&str; 5] = ["playback", "job", "analysis", "lease", "offline"];
impl Default for BackgroundJobMetrics {
    fn default() -> Self {
        Self {
            counts: [0; JOB_METRIC_SLOTS],
            oldest_age_seconds: [0; JOB_METRIC_SLOTS],
            source_io_reservations: 0,
            source_recovery_pending: 0,
            legacy_pending: 0,
            source_leases: [0; SOURCE_LEASE_KINDS.len()],
            source_readers_per_root: 0,
            source_lease_schema_version: 0,
        }
    }
}

/// Parse the bounded aggregate carried in the existing Store metrics read.
/// Reject malformed snapshots instead of publishing a misleading empty queue.
pub(crate) fn background_job_metrics(
    json: &str,
) -> Result<BackgroundJobMetrics, crate::error::StoreError> {
    #[derive(Deserialize)]
    struct Aggregate {
        jobs: Vec<JobCount>,
        source_io_reservations: i64,
        source_recovery_pending: i64,
        legacy_pending: i64,
        #[serde(default)]
        source_leases: std::collections::BTreeMap<String, i64>,
        #[serde(default)]
        source_readers_per_root: i64,
        #[serde(default)]
        source_lease_schema_version: i64,
    }
    let rows: Aggregate = serde_json::from_str(json).map_err(|error| {
        crate::error::StoreError::Database(format!("background metrics: {error}"))
    })?;
    let mut metrics = BackgroundJobMetrics {
        source_io_reservations: rows.source_io_reservations,
        source_recovery_pending: rows.source_recovery_pending,
        legacy_pending: rows.legacy_pending,
        source_leases: SOURCE_LEASE_KINDS
            .map(|kind| rows.source_leases.get(kind).copied().unwrap_or(0).max(0)),
        source_readers_per_root: rows.source_readers_per_root,
        source_lease_schema_version: rows.source_lease_schema_version,
        ..Default::default()
    };
    for row in rows.jobs {
        if let (Some(kind), Some(state)) = (
            JOB_METRIC_KINDS.iter().position(|name| *name == row.kind),
            JOB_METRIC_STATES.iter().position(|name| *name == row.state),
        ) {
            let slot = kind * JOB_METRIC_STATES.len() + state;
            metrics.counts[slot] = row.count.max(0);
            metrics.oldest_age_seconds[slot] = row.oldest_age_ms.max(0) / 1000;
        }
    }
    Ok(metrics)
}

// ---------------------------------------------------------------------------
// Activity groups, pause, and the Activity page's queue observations.
// ---------------------------------------------------------------------------

/// The Activity page's job groups, in display order.
pub const JOB_GROUPS: [&str; 6] = [
    "library",
    "analysis",
    "dv",
    "prep",
    "subtitles",
    "housekeeping",
];

/// The group a stored job kind belongs to. This is the one mapping: its SQL
/// form, `job_group_sql!`, spells the same rules for statements, and a test
/// holds the two equal for every kind. A kind this binary does not know is
/// housekeeping.
#[must_use]
pub fn job_group(kind: &str) -> &'static str {
    match kind {
        "library_scan" | "metadata_refresh" => "library",
        "fragment_index_build"
        | "fragment_index_publish"
        | "media_probe"
        | "semantic_embedding"
        | "audio_equivalence_scan" => "analysis",
        "transcode_prepare"
        | "encoded_output_prepare"
        | "copy_output_prepare"
        | "split_true_hd_prepare"
        | "audio_packet_prepare"
        | "artifact_hydrate"
        | "artifact_verify" => "prep",
        // Generated HDR10+ is made from a Dolby Vision title's RPUs.
        "hdr10plus_generation" => "dv",
        kind if kind.starts_with("dv_") => "dv",
        kind if kind.starts_with("subtitle_") => "subtitles",
        _ => "housekeeping",
    }
}

/// Kinds whose failed or cancelled jobs the administrator retry accepts.
#[must_use]
pub fn kind_supports_retry(kind: &str) -> bool {
    matches!(
        kind,
        "transcode_prepare" | "fragment_index_build" | "artifact_hydrate" | "dv_refit"
    )
}

/// [`kind_supports_retry`] as a SQL list, for `kind IN ...`; a test holds
/// the two equal for every kind.
pub(crate) const RETRYABLE_KINDS_SQL: &str =
    "('transcode_prepare','fragment_index_build','artifact_hydrate','dv_refit')";

/// Whether a failed job's last error settles the work, so it is not a failure
/// to attend to and takes no retry. Either newer work replaced the job, or
/// the error is a verdict about its file, not about the run.
///
/// Replaced:
///
/// - `fragment_index_build` / `publication_superseded`, `pipeline_superseded`,
///   `source_superseded`, `source_deleted`: a newer index serves the file, or
///   the engine or the file the job names is no longer the current one. The
///   request it ran for ends under the same code, and
///   `analysis_failure_actionable_sql` reads it the same way.
///   `source_changed` is not one of them: the worker also reports it when the
///   file's own metadata moved while its size and time did not, and then
///   nothing queues the index again. Once the catalogue holds another
///   revision, `source_replaced_sql` retires that job like any other.
///
/// A verdict: the work ran to completion on good reads and the answer is that
/// this revision of the file cannot be done. Running it again gives the same
/// answer; a changed file is a new revision under a new key and gets new
/// work.
///
/// - `fragment_index_build` / `unsupported`: the indexer's
///   [`IndexRefusal::Unsupported`](crate::segplan::IndexRefusal), "the build
///   cannot succeed for this source". Every other index failure code names a
///   budget, a timeout, source I/O or the tool, which another run can change.
/// - `fragment_index_build` / `source_video_short`: the index process exited
///   successfully on reads the pass vouches for, and the selected video's
///   own packets end before the duration that stream declares. The plain
///   `index_video_shortfall` is no verdict: it is what a pass that did not
///   check its reads records, and running it again settles which it was.
/// - `fragment_index_build` / `source_video_damaged`: the pass read the whole
///   source without a read or demux error, and its video holds NAL units
///   that do not parse, so no complete index of it can be built.
/// - `media_probe` / `probe_refused`: FFprobe ran to completion and refused
///   the file ([`ProbeError::is_file_verdict`](crate::error::ProbeError)). A
///   probe that could not run retries as `probe_failed`.
/// - `audio_packet_prepare` / `audio_packet_source_invalid`: the packet census
///   read the whole track of an unchanged file without an error, and its
///   packets do not form a timeline a source copy can be proven against.
/// - `dv_title_scan` / `title_scan_refused`: the scanner read the whole
///   selected video of an unchanged file without an error and refused its
///   content. A changed file or another scanner demands the title again. A
///   scan that could not finish retries under its own code.
#[must_use]
pub fn failure_is_settled(kind: &str, code: &str) -> bool {
    matches!(
        (kind, code),
        (
            "fragment_index_build",
            "unsupported"
                | "source_video_short"
                | "source_video_damaged"
                | "publication_superseded"
                | "pipeline_superseded"
                | "source_superseded"
                | "source_deleted"
        ) | ("media_probe", "probe_refused")
            | ("audio_packet_prepare", "audio_packet_source_invalid")
            | ("dv_title_scan", "title_scan_refused")
    )
}

/// [`failure_is_settled`] as a SQL condition over the kind column
/// `$kind` and the error code column `$code` (NULL is no verdict); a test
/// holds the two equal.
macro_rules! settled_failure_sql {
    ($kind:literal, $code:literal) => {
        concat!(
            "((",
            $kind,
            " = 'fragment_index_build' AND COALESCE(",
            $code,
            ", '') IN ('unsupported','source_video_short','source_video_damaged',",
            "'publication_superseded','pipeline_superseded','source_superseded','source_deleted'))",
            " OR (",
            $kind,
            " = 'media_probe' AND COALESCE(",
            $code,
            ", '') = 'probe_refused')",
            " OR (",
            $kind,
            " = 'audio_packet_prepare' AND COALESCE(",
            $code,
            ", '') = 'audio_packet_source_invalid')",
            " OR (",
            $kind,
            " = 'dv_title_scan' AND COALESCE(",
            $code,
            ", '') = 'title_scan_refused'))"
        )
    };
}

/// Whether the job aliased `$job` hydrates artwork that no location row
/// advertises any more. Such a copy has no source and the administrator retry
/// refuses it (`source_changed`), so its failure is not one to attend to; the
/// artwork's own derivative job makes it again when it is wanted.
macro_rules! artwork_unheld_sql {
    ($job:literal) => {
        concat!(
            "(",
            $job,
            ".kind = 'artifact_hydrate' AND substr(json_extract(",
            $job,
            ".payload_json, '$.artifact_key'), 1, 8) = 'artwork:' AND NOT EXISTS (",
            "SELECT 1 FROM background_artwork_locations held WHERE held.artifact_key = substr(json_extract(",
            $job,
            ".payload_json, '$.artifact_key'), 9)))"
        )
    };
}

/// Whether the payload of the job aliased `$job` names a node fenced as
/// removed. It makes something only that node could use, so its failure is not
/// one to attend to and the administrator retry refuses it. The same fence
/// settles a failed analysis request (`analysis_failure_actionable_sql`).
macro_rules! departed_target_sql {
    ($job:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || ",
            "COALESCE(json_extract(",
            $job,
            ".payload_json, '$.target_node_id'), json_extract(",
            $job,
            ".payload_json, '$.intent.target_node_id')))"
        )
    };
}

/// Whether the job aliased `$job` reads a revision of a file the catalogue no
/// longer holds: the file was replaced or removed, so nothing can use what the
/// job would make, and the file as it is now gets work of its own. The rule a
/// failed request is judged by says the same (`analysis_failure_actionable_sql`).
/// A `subtitle_extract` names its revision through its request.
macro_rules! source_replaced_sql {
    ($job:literal) => {
        concat!(
            "((",
            $job,
            ".kind = 'fragment_index_build' AND NOT EXISTS (SELECT 1 FROM files source ",
            "WHERE source.id = json_extract(",
            $job,
            ".payload_json, '$.file_id') AND source.size = json_extract(",
            $job,
            ".payload_json, '$.source_size') AND source.mtime = json_extract(",
            $job,
            ".payload_json, '$.source_mtime'))) OR (",
            $job,
            ".kind = 'subtitle_extract' AND json_extract(",
            $job,
            ".payload_json, '$.track') IS NULL AND NOT EXISTS (SELECT 1 FROM analysis_requests asked ",
            "JOIN files source ON source.id = asked.file_id AND source.size = asked.source_size ",
            "AND source.mtime = asked.source_mtime WHERE asked.request_id = json_extract(",
            $job,
            ".payload_json, '$.source_generation'))))"
        )
    };
}

/// [`job_group`] as a SQL expression over the kind column `$kind`.
macro_rules! job_group_sql {
    ($kind:literal) => {
        concat!(
            "(CASE WHEN ", $kind, " IN ('library_scan','metadata_refresh') THEN 'library'",
            " WHEN ", $kind, " IN ('fragment_index_build','fragment_index_publish','media_probe','semantic_embedding','audio_equivalence_scan') THEN 'analysis'",
            " WHEN ", $kind, " IN ('transcode_prepare','encoded_output_prepare','copy_output_prepare','split_true_hd_prepare','audio_packet_prepare','artifact_hydrate','artifact_verify') THEN 'prep'",
            " WHEN substr(", $kind, ",1,3) = 'dv_' OR ", $kind, " = 'hdr10plus_generation' THEN 'dv'",
            " WHEN substr(", $kind, ",1,9) = 'subtitle_' THEN 'subtitles'",
            " ELSE 'housekeeping' END)"
        )
    };
}
pub(crate) use job_group_sql;

/// The replicated pause switch of a group, or of all background work
/// (`None`). A switch is on while its setting holds `true`.
#[must_use]
pub fn job_pause_key(group: Option<&str>) -> String {
    format!("jobs.paused.{}", group.unwrap_or("all"))
}

/// The replicated drain switch of a group, or of all background work
/// (`None`). While it holds `true`, new work of that group is declined at
/// admission ([`job_draining_sql`]); queued and running work continues.
#[must_use]
pub fn job_drain_key(group: Option<&str>) -> String {
    format!("jobs.draining.{}", group.unwrap_or("all"))
}

/// What one switch (a group's, or all work's) is set to. The routes that set
/// `paused` and `draining` keep them exclusive; should both be stored,
/// `paused` wins, since it is the stronger hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupState {
    Running,
    Draining,
    Paused,
}

impl GroupState {
    #[must_use]
    pub const fn from_switches(paused: bool, draining: bool) -> Self {
        if paused {
            Self::Paused
        } else if draining {
            Self::Draining
        } else {
            Self::Running
        }
    }
}

/// True while new work of kind `$kind` is declined at admission: its group,
/// or all background work, is draining. Over the admission body `$body`.
/// Only an admission that would create a job asks (joining live work is not
/// new work), and a request a viewer waits on (urgent priority, a playback
/// consumer, or an admission marked `viewer_waited`, which commits with the
/// viewer's own waiter) is never declined, as a pause never holds one up.
macro_rules! job_draining_sql {
    ($body:literal, $kind:literal) => {
        concat!(
            "(json_extract(", $body, ", '$.priority') < 3 AND COALESCE(json_extract(", $body,
            ", '$.request.consumer_kind'), '') NOT IN ",
            $crate::store::background_jobs_observation::playback_consumer_kinds_sql!(),
            " AND EXISTS (SELECT 1 FROM settings WHERE settings.key IN ('jobs.draining.all', 'jobs.draining.' || ",
            $crate::store::background_jobs_observation::job_group_sql!($kind),
            ") AND settings.value = 'true'))"
        )
    };
}
pub(crate) use job_draining_sql;

/// The analysis lane's own admission ([`job_draining_sql`] for requests):
/// a new analysis request is declined while the `analysis` group, or all
/// work, is draining, unless a viewer waits on it (`foreground` priority or
/// a `playback` trigger).
#[must_use]
pub fn analysis_lane_draining_sql(priority: &str, trigger: &str) -> String {
    format!(
        "({priority} != 'foreground' AND {trigger} != 'playback' AND EXISTS (SELECT 1 FROM settings \
           WHERE settings.key IN ('jobs.draining.all', 'jobs.draining.analysis') AND settings.value = 'true'))"
    )
}

/// The waiter consumer kinds that are a viewer waiting on playback; the
/// `playback` requester of [`REQUESTED_BY_SQL`].
macro_rules! playback_consumer_kinds_sql {
    () => {
        "('media_session','playback_fragment','playback_qualification','native_fel_head')"
    };
}
pub(crate) use playback_consumer_kinds_sql;

/// True while the group of the job `$job` (a table alias), or all
/// background work, is paused. Every claim refuses such a job; work already
/// running finishes.
///
/// A pause never holds up playback: a job at urgent priority (3 or more) or
/// one a viewer is waiting on (a pending playback waiter) is never paused.
macro_rules! job_paused_sql {
    ($job:literal, $kind:literal) => {
        concat!(
            "(", $job, ".priority < 3 AND NOT EXISTS (SELECT 1 FROM background_job_waiters paused_viewer",
            " WHERE paused_viewer.job_id = ", $job, ".id AND paused_viewer.state = 'pending'",
            " AND paused_viewer.consumer_kind IN ",
            $crate::store::background_jobs_observation::playback_consumer_kinds_sql!(),
            ") AND EXISTS (SELECT 1 FROM settings WHERE settings.key IN ('jobs.paused.all', 'jobs.paused.' || ",
            $crate::store::background_jobs_observation::job_group_sql!($kind),
            ") AND settings.value = 'true'))"
        )
    };
}
pub(crate) use job_paused_sql;

/// The analysis lane (`analysis_requests`, alias `request`) is the
/// `analysis` group: its claims refuse while that group, or all work, is
/// paused, except a request a viewer is waiting on (a live playback-analysis
/// waiter, or `foreground` priority). Every analysis claim path uses this.
pub(crate) fn analysis_lane_unpaused_sql(request: &str, now: &str) -> String {
    format!(
        "(NOT EXISTS (SELECT 1 FROM settings \
           WHERE settings.key IN ('jobs.paused.all', 'jobs.paused.analysis') AND settings.value = 'true') \
         OR {request}.priority = 'foreground' \
         OR ({request}.component = 'fragment_index' AND EXISTS (SELECT 1 FROM background_job_waiters paused_viewer \
           WHERE paused_viewer.request_scope = 'playback-analysis' AND paused_viewer.job_id = {request}.request_id \
             AND paused_viewer.state = 'pending' AND paused_viewer.deadline_ms > {now})))"
    )
}

/// Pace looks back this far: a group's succeeded attempts in the last 15
/// minutes, divided by 15, is its pace per minute.
pub const JOB_PACE_WINDOW_MS: i64 = 15 * 60 * 1000;
/// Churn looks back this far (the processing window).
pub const JOB_CHURN_WINDOW_MS: i64 = JOB_PROCESSING_WINDOW_MS;
/// "Finished recently" looks back this far.
pub const JOB_FINISHED_WINDOW_MS: i64 = 30 * 60 * 1000;
/// `failed_24h` looks back this far over failed jobs. Failure causes cover
/// every retained failure.
pub const JOB_CAUSE_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

/// Live and recently failed jobs of one kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindQueueObservation {
    pub kind: String,
    /// Running and cancelling.
    pub running: i64,
    pub queued: i64,
    /// Queued jobs the blocked definition ([`BlockedFacts`]) holds.
    pub blocked: i64,
    /// Failed jobs last updated inside [`JOB_CAUSE_WINDOW_MS`].
    pub failed_24h: i64,
    /// `created_at_ms` of the oldest queued job.
    pub oldest_queued_ms: Option<i64>,
}

/// The newest finished attempt of a kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedAttempt {
    pub job_id: String,
    pub node_id: String,
    pub started_at_ms: i64,
    pub finished_at_ms: i64,
}

/// One kind's attempts that finished inside [`JOB_FINISHED_WINDOW_MS`]:
///
/// - `paced`: attempts with outcome `succeeded` finished inside
///   [`JOB_PACE_WINDOW_MS`].
/// - `retries`, `yields`, `lost_leases` (the churn): attempts with outcome
///   `retry` (requeued and charged), `yielded` (requeued uncharged) and
///   `lease_expired` (abandoned, swept or taken over) finished inside
///   [`JOB_CHURN_WINDOW_MS`].
/// - `succeeded`, `failed`, `cancelled`: terminal attempts in the whole
///   window; `last` and `nodes` describe only those.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindAttemptWindow {
    pub kind: String,
    pub paced: i64,
    pub retries: i64,
    pub yields: i64,
    pub lost_leases: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub last: Option<FinishedAttempt>,
    #[serde(default)]
    pub nodes: Vec<String>,
    /// What the succeeded jobs found; only `library_scan` has it.
    #[serde(default)]
    pub scan: Option<ScanTotals>,
}

/// What the library scans in the window recorded, summed from their durable
/// request results. `jobs` is how many jobs those results cover: a retired
/// request takes its result with it, and at most [`SCAN_TOTALS_JOBS`] jobs are
/// read, so the sums describe every scan only when `jobs` equals the kind's
/// `succeeded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanTotals {
    pub jobs: i64,
    pub added: i64,
    pub updated: i64,
    pub unchanged: i64,
    pub removed: i64,
}

/// The most finished scans one overview read sums (each result can hold up to
/// [`super::background_jobs_library::MAX_LIBRARY_RESULT_BYTES`]).
pub(super) const SCAN_TOTALS_JOBS: i64 = 64;

/// Retained failures of one kind and last error code that no later run has
/// superseded (see [`later_run_ctes`]).
///
/// A `request_only` row counts failed analysis requests that never had a job
/// (skip markers, or a request that failed before admission); its `kind` is
/// the request's component and its group is `analysis`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureCause {
    pub kind: String,
    /// `last_error_code`; `unknown` when none was recorded.
    pub code: String,
    pub count: i64,
    pub last_ms: i64,
    /// Distinct owners of those jobs' last attempts (a request's target
    /// node); an empty name is a failure no node is known for.
    #[serde(default)]
    pub nodes: Vec<String>,
    /// Of `count`, those with no live later run: what a retry acts on when
    /// the kind takes one.
    #[serde(default)]
    pub retry_pending: i64,
    /// Of `count`, those whose newest later run is queued or running: the
    /// failure is being retried, whatever started the retry.
    #[serde(default)]
    pub retrying: i64,
    #[serde(default)]
    pub request_only: bool,
}

/// The Activity overview's history reads, each bounded by its window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobOverviewObservation {
    pub kinds: Vec<KindQueueObservation>,
    pub attempts: Vec<KindAttemptWindow>,
    pub causes: Vec<FailureCause>,
    /// Per-node counts (not capped rows).
    #[serde(default)]
    pub nodes: Vec<NodeJobCount>,
}

/// One node's share of the queue: jobs it is running (by owner), and queued
/// jobs pinned or targeted to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeJobCount {
    pub node_id: String,
    pub running: i64,
    pub queued_pinned: i64,
}

/// Where the next page of an `updated_at_ms DESC, id` listing starts: the
/// last row of the previous page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobListCursor {
    pub updated_at_ms: i64,
    pub id: String,
}

/// One group's queue and pace. `pace_per_min` is `completed_window`, the
/// group's succeeded attempts finished in the last [`JOB_PACE_WINDOW_MS`],
/// divided by the window's minutes; `eta_ms` is the queued work that can
/// start (queued less blocked) at that pace (`None` while the pace is zero;
/// the overview also leaves it out while the group is paused). `churn` is
/// the group's share of [`ActivitySummary::churn`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GroupActivity {
    pub id: &'static str,
    pub running: i64,
    pub queued: i64,
    pub blocked: i64,
    pub failed_24h: i64,
    pub completed_window: i64,
    pub pace_window_ms: i64,
    pub pace_per_min: f64,
    pub eta_ms: Option<i64>,
    pub last_finished_ms: Option<i64>,
    pub oldest_queued_ms: Option<i64>,
    pub churn: JobChurn,
}

/// Requeues in the last [`JOB_CHURN_WINDOW_MS`], by attempt outcome:
/// `retry` (charged), `yielded` (uncharged), `lease_expired` (lost lease).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct JobChurn {
    pub window_ms: i64,
    pub retries: i64,
    pub yields: i64,
    pub lost_leases: i64,
}

/// Retained, unsuperseded failures of one group and code. `kind` is the kind
/// with the most of them. `retry_count` is what `retry-cause` acts on now:
/// failures of kinds that take the administrator retry (and request-only
/// analysis failures) with no live later run; `retryable` is
/// `retry_count > 0`. `retrying` is how many of `count` have a queued or
/// running later run: they are being retried, so they are in neither
/// `retry_count` nor the failures nothing can retry, and a cause whose
/// `retrying` equals its `count` is work in progress. `request_only` is how
/// many of `count` are analysis requests without a job row, which the job
/// list cannot show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CauseActivity {
    pub group: &'static str,
    pub kind: String,
    pub code: String,
    pub count: i64,
    pub retry_count: i64,
    pub retrying: i64,
    pub request_only: i64,
    pub nodes: Vec<String>,
    pub retryable: bool,
    pub last_ms: i64,
    #[serde(skip)]
    kind_count: i64,
}

/// A kind's terminal attempts in the last [`JOB_FINISHED_WINDOW_MS`].
/// `last` is the newest (its job, node and duration). `scan` is set only when
/// it covers every succeeded job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FinishedActivity {
    pub group: &'static str,
    pub kind: String,
    pub count: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub last_ms: Option<i64>,
    pub nodes: Vec<String>,
    pub last: Option<FinishedAttempt>,
    pub scan: Option<ScanTotals>,
}

/// The overview's server-side arithmetic over [`JobOverviewObservation`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActivitySummary {
    pub groups: Vec<GroupActivity>,
    pub churn: JobChurn,
    pub causes: Vec<CauseActivity>,
    pub finished: Vec<FinishedActivity>,
    pub oldest_queued_ms: Option<i64>,
}

/// Group the per-kind observations: pace, ETA, churn, causes and finished.
#[must_use]
pub fn summarize_activity(observation: &JobOverviewObservation) -> ActivitySummary {
    let mut groups = JOB_GROUPS.map(|id| GroupActivity {
        id,
        running: 0,
        queued: 0,
        blocked: 0,
        failed_24h: 0,
        completed_window: 0,
        pace_window_ms: JOB_PACE_WINDOW_MS,
        pace_per_min: 0.0,
        eta_ms: None,
        last_finished_ms: None,
        oldest_queued_ms: None,
        churn: JobChurn {
            window_ms: JOB_CHURN_WINDOW_MS,
            retries: 0,
            yields: 0,
            lost_leases: 0,
        },
    });
    let slot = |kind: &str| {
        JOB_GROUPS
            .iter()
            .position(|group| *group == job_group(kind))
            .unwrap_or(JOB_GROUPS.len() - 1)
    };
    let earliest = |a: Option<i64>, b: Option<i64>| match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    for row in &observation.kinds {
        let group = &mut groups[slot(&row.kind)];
        group.running += row.running;
        group.queued += row.queued;
        group.blocked += row.blocked;
        group.failed_24h += row.failed_24h;
        group.oldest_queued_ms = earliest(group.oldest_queued_ms, row.oldest_queued_ms);
    }
    let mut churn = JobChurn {
        window_ms: JOB_CHURN_WINDOW_MS,
        retries: 0,
        yields: 0,
        lost_leases: 0,
    };
    let mut finished = Vec::new();
    for row in &observation.attempts {
        let group = &mut groups[slot(&row.kind)];
        group.completed_window += row.paced;
        let last_ms = row.last.as_ref().map(|last| last.finished_at_ms);
        group.last_finished_ms = group.last_finished_ms.max(last_ms);
        group.churn.retries += row.retries;
        group.churn.yields += row.yields;
        group.churn.lost_leases += row.lost_leases;
        churn.retries += row.retries;
        churn.yields += row.yields;
        churn.lost_leases += row.lost_leases;
        let count = row.succeeded + row.failed + row.cancelled;
        if count > 0 {
            finished.push(FinishedActivity {
                group: job_group(&row.kind),
                kind: row.kind.clone(),
                count,
                succeeded: row.succeeded,
                failed: row.failed,
                cancelled: row.cancelled,
                last_ms,
                nodes: row.nodes.clone(),
                last: row.last.clone(),
                scan: row.scan.filter(|scan| scan.jobs == row.succeeded),
            });
        }
    }
    finished.sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then_with(|| a.kind.cmp(&b.kind)));
    let window_minutes = JOB_PACE_WINDOW_MS / 60_000;
    for group in &mut groups {
        #[allow(clippy::cast_precision_loss)]
        let pace = group.completed_window as f64 / window_minutes as f64;
        group.pace_per_min = pace;
        let startable = group.queued.saturating_sub(group.blocked).max(0);
        group.eta_ms = (group.completed_window > 0)
            .then(|| startable.saturating_mul(JOB_PACE_WINDOW_MS) / group.completed_window);
    }
    let mut causes: Vec<CauseActivity> = Vec::new();
    for row in &observation.causes {
        // A request-only failure is analysis work whatever its component.
        let group = if row.request_only {
            "analysis"
        } else {
            job_group(&row.kind)
        };
        let retry_count = if row.request_only || kind_supports_retry(&row.kind) {
            row.retry_pending
        } else {
            0
        };
        let index = causes
            .iter()
            .position(|cause| cause.group == group && cause.code == row.code)
            .unwrap_or_else(|| {
                causes.push(CauseActivity {
                    group,
                    kind: row.kind.clone(),
                    code: row.code.clone(),
                    count: 0,
                    retry_count: 0,
                    retrying: 0,
                    request_only: 0,
                    nodes: Vec::new(),
                    retryable: false,
                    last_ms: row.last_ms,
                    kind_count: 0,
                });
                causes.len() - 1
            });
        let cause = &mut causes[index];
        cause.count += row.count;
        cause.retry_count += retry_count;
        cause.retrying += row.retrying;
        if row.request_only {
            cause.request_only += row.count;
        }
        cause.retryable = cause.retry_count > 0;
        cause.last_ms = cause.last_ms.max(row.last_ms);
        if row.count > cause.kind_count {
            cause.kind.clone_from(&row.kind);
            cause.kind_count = row.count;
        }
        for node in row.nodes.iter().filter(|node| !node.is_empty()) {
            if !cause.nodes.contains(node) {
                cause.nodes.push(node.clone());
            }
        }
        cause.nodes.sort();
    }
    causes.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| b.last_ms.cmp(&a.last_ms))
    });
    let oldest_queued_ms = groups.iter().fold(None, |oldest, group| {
        earliest(oldest, group.oldest_queued_ms)
    });
    ActivitySummary {
        groups: groups.to_vec(),
        churn,
        causes,
        finished,
        oldest_queued_ms,
    }
}

/// Yield codes that say the node was interrupted or busy for the moment,
/// not that it cannot run the job; they never make a job blocked.
/// `title_qualification_continuation` is here because a title turn hands
/// back under it only after storing its verdict or finding nothing due
/// (`hand_back_code` in the title worker): the job waits for its own work.
/// `artifact_delivery_failed` is a copy only that node can take and tries
/// again by itself, so "waits for another node" would be untrue.
/// The `title_yielded_*` and `title_playback_released` codes are the title
/// worker's own reasons for stopping a turn (`yielding`).
macro_rules! transient_yield_sql {
    ($code:literal) => {
        concat!(
            "(", $code, " LIKE '%interrupted' OR ", $code, " LIKE '%preempted' OR ",
            $code, " LIKE '%busy' OR ", $code,
            " IN ('lease_lost','pass_deadline','worker_retired','retention_capacity','waiting_for_playback_capacity',",
            "'awaiting_artifact_repair','artifact_delivery_failed','cache_maintenance','source_changed','source_attestation_timeout',",
            "'library_turn_limit','title_qualification_continuation','title_playback_released',",
            "'title_yielded_to_probe','title_yielded_to_own_playback','title_yielded_to_playback_title'))"
        )
    };
}

/// The oldest pending library request's scan sidecar `waiting_on`, over
/// the alias `job`.
const WAITING_ON_SQL: &str = r#"(SELECT scan.waiting_on FROM background_library_requests request
      JOIN background_job_waiters waiter ON waiter.request_scope = 'library' AND waiter.request_id = request.request_id
      JOIN background_scan_request_v2 scan ON scan.request_id = request.request_id
      WHERE job.kind = 'library_scan' AND request.job_id = job.id AND waiter.state = 'pending'
      ORDER BY waiter.created_at_ms, request.request_id LIMIT 1)"#;

/// Why a queued job cannot start as things are, as [`BlockedFacts`] JSON,
/// or NULL. Over the alias `job`; only queued rows are examined.
///
/// - `root_unreadable`: a library scan whose oldest pending request waits on
///   a library folder a node could not read (`waiting_on`
///   `root_unreadable:<path>`; `detail` is the path).
/// - `target_removed`: the job is pinned to a node membership has removed
///   (`refused_by` is that node).
/// - `holder_unreachable`: its last attempt was handed back because the
///   node that holds the artwork it copies could not be asked
///   (`artwork_holder_unreachable`). `refused_by` is that holder, which the
///   hand-back left in the job's checkpoint (`waiting_for_node`). The job is
///   tried again on its own; it is blocked because it cannot finish until
///   the holder answers.
/// - `refused`: its last two attempts both yielded (a node-local refusal:
///   requeued without being charged) on the same node with the same code,
///   and that code is neither a transient interruption nor a title turn's
///   settled hand-back. `refused_by` is that
///   node, `detail` the code, `suggested_node` the newest other node that
///   succeeded a job of the same kind in the last 30 minutes.
pub(super) fn blocked_sql() -> String {
    format!(
        r#"(CASE WHEN job.state != 'queued' THEN NULL
  WHEN {WAITING_ON_SQL} LIKE 'root_unreadable:%'
    THEN json_object('code', 'root_unreadable', 'detail', substr({WAITING_ON_SQL}, 17))
  WHEN job.target_node_id IS NOT NULL AND EXISTS (SELECT 1 FROM settings
      WHERE settings.key = 'internal.cluster_job_owner_removed.' || job.target_node_id)
    THEN json_object('code', 'target_removed', 'refused_by', job.target_node_id)
  WHEN (SELECT latest.outcome = 'yielded' AND latest.error_code = 'artwork_holder_unreachable'
      FROM background_job_attempts latest WHERE latest.job_id = job.id
      ORDER BY latest.fence DESC LIMIT 1)
    THEN json_object('code', 'holder_unreachable',
      'refused_by', json_extract(job.checkpoint_json, '$.waiting_for_node'))
  ELSE (SELECT CASE WHEN facts.refused
      THEN json_object('code', 'refused', 'refused_by', facts.node_id, 'detail', facts.code,
        'suggested_node', (SELECT other.owner_node_id FROM background_job_attempts other
          JOIN background_jobs sibling ON sibling.id = other.job_id
          WHERE other.finished_at_ms > json_extract($1, '$.now_ms') - 1800000
            AND other.outcome = 'succeeded' AND sibling.kind = job.kind
            AND other.owner_node_id != facts.node_id
          ORDER BY other.finished_at_ms DESC LIMIT 1)) END
    FROM (SELECT COUNT(*) = 2 AND COUNT(DISTINCT recent.owner_node_id) = 1
        AND COUNT(DISTINCT recent.error_code) = 1 AND SUM(recent.error_code IS NULL) = 0
        AND SUM(recent.outcome IS NOT 'yielded') = 0 AND SUM({transient}) = 0 AS refused,
        MAX(recent.owner_node_id) AS node_id, MAX(recent.error_code) AS code
      FROM (SELECT owner_node_id, error_code, outcome FROM background_job_attempts
        WHERE job_id = job.id ORDER BY fence DESC LIMIT 2) recent) facts) END)"#,
        transient = transient_yield_sql!("recent.error_code"),
    )
}

/// Live jobs and recently failed ones per kind; see [`KindQueueObservation`].
pub(super) fn kind_queue_sql() -> String {
    format!(
        r#"SELECT json_object('kind', kind, 'running', SUM(state IN ('running','cancelling')),
    'queued', SUM(state = 'queued'), 'blocked', SUM(blocked IS NOT NULL),
    'failed_24h', SUM(state = 'failed' AND NOT {verdict}),
    'oldest_queued_ms', MIN(CASE WHEN state = 'queued' THEN created_at_ms END)) AS result_json
FROM (SELECT job.kind, job.state, job.created_at_ms, job.last_error_code, {blocked} AS blocked
  FROM background_jobs job
  WHERE job.state IN ('queued','running','cancelling')
     OR (job.state = 'failed' AND job.updated_at_ms > json_extract($1, '$.failed_after_ms')
       AND NOT {unheld} AND NOT {departed} AND NOT {replaced}))
GROUP BY kind ORDER BY kind LIMIT 128"#,
        blocked = blocked_sql(),
        verdict = settled_failure_sql!("kind", "last_error_code"),
        unheld = artwork_unheld_sql!("job"),
        departed = departed_target_sql!("job"),
        replaced = source_replaced_sql!("job"),
    )
}

/// Attempts finished in the window, per kind; see [`KindAttemptWindow`].
/// `background_job_attempts_retention` orders `finished_at_ms`.
pub(super) const ATTEMPT_WINDOW_SQL: &str = r#"
SELECT json_object('kind', job.kind,
    'paced', SUM(attempt.outcome = 'succeeded' AND attempt.finished_at_ms > json_extract($1, '$.pace_after_ms')),
    'retries', SUM(attempt.outcome = 'retry' AND attempt.finished_at_ms > json_extract($1, '$.churn_after_ms')),
    'yields', SUM(attempt.outcome = 'yielded' AND attempt.finished_at_ms > json_extract($1, '$.churn_after_ms')),
    'lost_leases', SUM(attempt.outcome = 'lease_expired' AND attempt.finished_at_ms > json_extract($1, '$.churn_after_ms')),
    'succeeded', SUM(attempt.outcome = 'succeeded'), 'failed', SUM(attempt.outcome = 'failed'),
    'cancelled', SUM(attempt.outcome = 'cancelled'),
    'last', json((SELECT json_object('job_id', latest.job_id, 'node_id', latest.owner_node_id,
        'started_at_ms', latest.started_at_ms, 'finished_at_ms', latest.finished_at_ms)
      FROM background_job_attempts latest JOIN background_jobs latest_job ON latest_job.id = latest.job_id
      WHERE latest.finished_at_ms > json_extract($1, '$.finished_after_ms')
        AND latest.finished_at_ms <= json_extract($1, '$.now_ms')
        AND latest.outcome IN ('succeeded','failed','cancelled') AND latest_job.kind = job.kind
      ORDER BY latest.finished_at_ms DESC, latest.job_id DESC LIMIT 1)),
    'nodes', json((SELECT json_group_array(node) FROM (SELECT DISTINCT finished.owner_node_id AS node
      FROM background_job_attempts finished JOIN background_jobs finished_job ON finished_job.id = finished.job_id
      WHERE finished.finished_at_ms > json_extract($1, '$.finished_after_ms')
        AND finished.finished_at_ms <= json_extract($1, '$.now_ms')
        AND finished.outcome IN ('succeeded','failed','cancelled') AND finished_job.kind = job.kind
      ORDER BY node LIMIT 64)))) AS result_json
FROM background_job_attempts attempt JOIN background_jobs job ON job.id = attempt.job_id
WHERE attempt.finished_at_ms > json_extract($1, '$.finished_after_ms')
  AND attempt.finished_at_ms <= json_extract($1, '$.now_ms')
GROUP BY job.kind ORDER BY job.kind LIMIT 128
"#;

/// What the newest succeeded library scans in the window recorded; see
/// [`ScanTotals`]. Requests that shared one scan each hold a copy of its
/// result, so equal results for the same input count once; a targeted request
/// for another path, or scanned again later, holds its own. Changes add up
/// across scans, but unchanged files are a state: scanning a library twice
/// does not double them, so each path counts its newest result, and a full
/// scan's stands for every path in its library. Overlapping targeted paths
/// (a show and one of its seasons, or a symlink) still count separately.
pub(super) const SCAN_TOTALS_SQL: &str = r#"
WITH finished AS (
  SELECT attempt.job_id FROM background_job_attempts attempt JOIN background_jobs job ON job.id = attempt.job_id
  WHERE attempt.finished_at_ms > json_extract($1, '$.finished_after_ms')
    AND attempt.finished_at_ms <= json_extract($1, '$.now_ms')
    AND attempt.outcome = 'succeeded' AND job.kind = 'library_scan'
  ORDER BY attempt.finished_at_ms DESC, attempt.job_id DESC LIMIT json_extract($1, '$.scan_jobs')
), reports AS (
  SELECT request.job_id AS job_id, request.library_id AS library_id,
    json_extract(request.input_json, '$.kind') AS kind,
    rtrim(json_extract(request.input_json, '$.path'), '/') AS path,
    json_extract(request.result_json, '$.scan.report') AS report,
    MAX(request.completed_at_ms) AS completed_at_ms
  FROM finished JOIN background_library_requests request ON request.job_id = finished.job_id
  WHERE json_extract(request.result_json, '$.outcome') = 'completed'
  GROUP BY 1, 2, 3, 4, 5
), ranked AS (
  SELECT job_id, kind, report,
    ROW_NUMBER() OVER (PARTITION BY library_id, kind, path ORDER BY completed_at_ms DESC, job_id DESC, report) AS age,
    MAX(kind = 'full') OVER (PARTITION BY library_id) AS has_full
  FROM reports
)
SELECT json_object('jobs', COUNT(DISTINCT job_id),
    'added', COALESCE(SUM(json_extract(report, '$.added')), 0),
    'updated', COALESCE(SUM(json_extract(report, '$.updated')), 0),
    'unchanged', COALESCE(SUM(CASE WHEN age = 1 AND (kind = 'full' OR NOT has_full)
      THEN json_extract(report, '$.unchanged') END), 0),
    'removed', COALESCE(SUM(json_extract(report, '$.removed_files')), 0)) AS result_json
FROM ranked
"#;

/// The indexes the later-run lookups seek on: SQLite migration v157, and on
/// the replicated store an extension install (`IF NOT EXISTS`, indexes
/// only) checked by [`LATER_RUN_INDEXES_SQL`].
pub(crate) const LATER_RUN_INDEXES_SCHEMA: &str =
    include_str!("background_jobs_activity_indexes.sql");

/// The number of indexes [`LATER_RUN_INDEXES_SCHEMA`] creates.
#[cfg(feature = "hiqlite-store")]
pub(crate) const LATER_RUN_INDEX_COUNT: i64 = 2;

/// How many of the [`LATER_RUN_INDEXES_SCHEMA`] indexes exist (`count`).
#[cfg(feature = "hiqlite-store")]
pub(crate) const LATER_RUN_INDEXES_SQL: &str = "SELECT COUNT(*) AS count FROM sqlite_master \
     WHERE type = 'index' AND name IN ('background_jobs_later_run', 'analysis_requests_later_run')";

/// [`LATER_RUN_INDEXES_SCHEMA`] one statement at a time.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn later_run_index_statements() -> Vec<&'static str> {
    LATER_RUN_INDEXES_SCHEMA
        .split("-- next statement\n")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .collect()
}

/// A later run counts as superseding its failure, for the counts and the
/// cause list, when it `succeeded` (fixed) or `failed` (the newer failure
/// stands for the work, so one piece of work is counted once however often
/// a retry fails). Either way the older failure is not retried. A cancelled
/// run says nothing about the work, with one exception:
/// [`ARTWORK_NOT_HELD`].
pub(crate) const SUPERSEDING_RUN_STATES_SQL: &str = "('succeeded','failed')";

/// The code a hydration is stopped (cancelled) with when no other node holds
/// the artwork. That is the end of the work, not an interruption of it: there
/// is nothing to copy, so it supersedes an earlier failure to copy it.
pub const ARTWORK_NOT_HELD: &str = "artwork_not_held";

/// The newest later run of each failed or cancelled job: the one predicate
/// for "has a retry". `originals` names a CTE or table of those jobs with
/// the `background_jobs` columns `id, kind, dedupe_key, created_at_ms,
/// updated_at_ms, payload_json`. Defines the CTEs `run_of` and
/// `newest_run(original_id, job_id, run_state, supersedes)`, where
/// `run_state` is `queued`, `running`, `succeeded`, `failed` or `cancelled`,
/// and `supersedes` is 1 for a run that settles its failure
/// ([`SUPERSEDING_RUN_STATES_SQL`], [`ARTWORK_NOT_HELD`]).
///
/// A later run is the same work started again after this job, by any path:
///
/// - Every kind: a newer job of the same kind and `dedupe_key`. The
///   administrator retry (`retry_background_job`) enqueues under the
///   original key, so it is one, and so is discovery or a viewer starting
///   the work again, which a retry would have joined. A cancelling run is
///   still live (`running`). A `fragment_index_build` is keyed
///   `fragment:<cache_key>`, the exact artifact, whichever node asked.
/// - `fragment_index_build` also: its retry is an analysis request
///   (`enqueue_analysis_request_with`), as is every other start of the
///   work, and a request has no job until it is submitted (or never, when
///   an existing artifact satisfies it). Such a request created since this
///   job last changed is a later run when it is for the same work: either
///   it resolved to the same artifact (`result_cache_key` is the job's
///   `cache_key`), or it is unresolved and repeats the video identity and
///   pipeline (which fix the job's `pipeline_digest`) of a request this job
///   served, read through the job's `analysis` waiters. A request for
///   another video identity or pipeline is other work. The target node is
///   not compared: the build is node-independent (every node's request
///   joins the one `fragment:<cache_key>` job, and the administrator retry
///   targets the node that takes it). Only when the job's own requests are
///   no longer known (no `analysis` waiter) does the source alone decide.
///   `submitted` reads `running`, `ready` reads `succeeded`; once a request
///   has a job, that job is the later run. A forced request (the
///   administrator retry) names a generation of its own, which is part of its
///   job's `cache_key` and so of its `dedupe_key`: that job is found through
///   the request, and is the same work when it reads the same source bytes
///   with the same `pipeline_digest`. A cancelled one is passed over.
/// - `subtitle_text_model_operation` and `subtitle_model_operation` also: a
///   newer operation for the same node and model (`target_node_id` and
///   `model_id` of the payload), under any key. The self-install pass keys
///   each operation by the worker boot and its count of failures, so the
///   operation that replaces a failed one never repeats its key. A cancelled
///   one is passed over: it ran nothing, and must not bring back a failure an
///   operation before it had fixed.
/// - `subtitle_extract` also: a newer `subtitle_source` request for the same
///   revision of the file. An administrator's retry and a new engine each
///   make a request of their own, whose id is the job's key, so the run that
///   replaces a failed one never repeats its key. A cancelled one is passed
///   over.
///
/// A job whose newest later run succeeded is superseded; one whose newest
/// later run is queued or running has a live retry. The lookups seek on
/// [`LATER_RUN_INDEXES_SCHEMA`]. The joins through the requests are pinned
/// with `CROSS JOIN`, or SQLite starts them from every retained `analysis`
/// waiter or every index request.
pub(super) fn later_run_ctes(originals: &str) -> String {
    format!(
        r#"run_of AS (
  SELECT original.id AS original_id, run.id AS job_id,
    CASE run.state WHEN 'cancelling' THEN 'running' ELSE run.state END AS run_state,
    run.created_at_ms AS at_ms,
    (run.state IN {SUPERSEDING_RUN_STATES_SQL} OR (run.kind = 'artifact_hydrate'
      AND run.state = 'cancelled' AND COALESCE(run.last_error_code, '') = '{ARTWORK_NOT_HELD}')) AS supersedes
  FROM {originals} original JOIN background_jobs run ON run.kind = original.kind
    AND run.dedupe_key = original.dedupe_key
    AND (run.created_at_ms > original.created_at_ms
      OR (run.created_at_ms = original.created_at_ms AND run.id > original.id))
  UNION ALL
  SELECT original.id, NULL,
    CASE request.state WHEN 'submitted' THEN 'running' WHEN 'ready' THEN 'succeeded' ELSE request.state END,
    request.created_at_ms, request.state IN ('ready','failed')
  FROM {originals} original JOIN analysis_requests request ON request.component = 'fragment_index'
    AND request.file_id = json_extract(original.payload_json, '$.file_id')
    AND request.source_size = json_extract(original.payload_json, '$.source_size')
    AND request.source_mtime = json_extract(original.payload_json, '$.source_mtime')
    AND request.created_at_ms >= original.updated_at_ms
  WHERE original.kind = 'fragment_index_build'
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters linked
      WHERE linked.request_scope = 'analysis' AND linked.request_id = request.request_id)
    AND (request.result_cache_key = json_extract(original.payload_json, '$.cache_key')
      OR (COALESCE(request.result_cache_key, '') = '' AND (EXISTS (
          SELECT 1 FROM background_job_waiters served CROSS JOIN analysis_requests own
            ON own.request_id = served.request_id
          WHERE served.job_id = original.id AND served.request_scope = 'analysis'
            AND own.component = 'fragment_index' AND own.video_identity = request.video_identity
            AND own.pipeline_version = request.pipeline_version)
        OR NOT EXISTS (SELECT 1 FROM background_job_waiters served CROSS JOIN analysis_requests own
            ON own.request_id = served.request_id
          WHERE served.job_id = original.id AND served.request_scope = 'analysis'))))
  UNION ALL
  SELECT original.id, run.id,
    CASE run.state WHEN 'cancelling' THEN 'running' ELSE run.state END,
    run.created_at_ms, run.state IN {SUPERSEDING_RUN_STATES_SQL}
  FROM {originals} original CROSS JOIN analysis_requests request ON request.component = 'fragment_index'
    AND request.file_id = json_extract(original.payload_json, '$.file_id')
    AND request.source_size = json_extract(original.payload_json, '$.source_size')
    AND request.source_mtime = json_extract(original.payload_json, '$.source_mtime')
  CROSS JOIN background_job_waiters linked ON linked.request_scope = 'analysis'
    AND linked.request_id = request.request_id
  CROSS JOIN background_jobs run ON run.id = linked.job_id AND run.kind = original.kind
    AND run.dedupe_key != original.dedupe_key AND run.state != 'cancelled'
    AND (run.created_at_ms > original.created_at_ms
      OR (run.created_at_ms = original.created_at_ms AND run.id > original.id))
    AND json_extract(run.payload_json, '$.source_sha256') = json_extract(original.payload_json, '$.source_sha256')
    AND json_extract(run.payload_json, '$.pipeline_digest') = json_extract(original.payload_json, '$.pipeline_digest')
  WHERE original.kind = 'fragment_index_build'
  UNION ALL
  SELECT original.id, run.id,
    CASE run.state WHEN 'cancelling' THEN 'running' ELSE run.state END,
    run.created_at_ms, run.state IN {SUPERSEDING_RUN_STATES_SQL}
  FROM {originals} original JOIN background_jobs run ON run.kind = original.kind
    AND run.dedupe_key != original.dedupe_key AND run.state != 'cancelled'
    AND (run.created_at_ms > original.created_at_ms
      OR (run.created_at_ms = original.created_at_ms AND run.id > original.id))
    AND json_extract(run.payload_json, '$.target_node_id') = json_extract(original.payload_json, '$.target_node_id')
    AND json_extract(run.payload_json, '$.model_id') = json_extract(original.payload_json, '$.model_id')
  WHERE original.kind IN ('subtitle_text_model_operation','subtitle_model_operation')
  UNION ALL
  SELECT original.id, (SELECT linked.job_id FROM background_job_waiters linked
      WHERE linked.request_scope = 'subtitle' AND linked.request_id = request.request_id),
    CASE request.state WHEN 'submitted' THEN 'running' WHEN 'ready' THEN 'succeeded' ELSE request.state END,
    request.created_at_ms, request.state IN ('ready','failed')
  FROM {originals} original CROSS JOIN analysis_requests own
      ON own.request_id = json_extract(original.payload_json, '$.source_generation')
    CROSS JOIN analysis_requests request ON request.file_id = own.file_id
    AND request.source_size = own.source_size AND request.source_mtime = own.source_mtime
    AND request.component = 'subtitle_source' AND request.request_id != own.request_id
    AND request.created_at_ms > own.created_at_ms AND request.state != 'cancelled'
  WHERE original.kind = 'subtitle_extract'
    AND json_extract(original.payload_json, '$.track') IS NULL
), newest_run AS (
  SELECT original_id, job_id, run_state, supersedes, MAX(at_ms) AS at_ms FROM run_of GROUP BY original_id
)"#
    )
}

/// Every retained failed job no later run has superseded (see
/// [`SUPERSEDING_RUN_STATES_SQL`]), by kind and last error code, at most
/// `$.cause_limit` rows; see [`FailureCause`]. A settled failure
/// ([`failure_is_settled`]) is not a cause, nor is a copy of artwork nobody
/// holds (`artwork_unheld_sql`), work only a removed node could use
/// (`departed_target_sql`) or work on a replaced file (`source_replaced_sql`).
pub(super) fn causes_sql() -> String {
    let runs = later_run_ctes("originals");
    format!(
        r#"WITH originals AS (
  SELECT id, kind, dedupe_key, created_at_ms, updated_at_ms, payload_json,
    COALESCE(last_error_code, 'unknown') AS code
  FROM background_jobs WHERE state = 'failed' AND NOT {verdict}
), {runs}, counted AS (
  SELECT originals.kind, originals.code, originals.updated_at_ms, run.run_state,
    (SELECT attempt.owner_node_id FROM background_job_attempts attempt WHERE attempt.job_id = originals.id
      ORDER BY attempt.fence DESC LIMIT 1) AS node
  FROM originals LEFT JOIN newest_run run ON run.original_id = originals.id
  WHERE COALESCE(run.supersedes, 0) = 0 AND NOT {unheld} AND NOT {departed} AND NOT {replaced}
)
SELECT json_object('kind', kind, 'code', code, 'count', COUNT(*), 'last_ms', MAX(updated_at_ms),
    'retry_pending', SUM(run_state IS NULL OR run_state NOT IN ('queued','running')),
    'retrying', SUM(run_state IS NOT NULL AND run_state IN ('queued','running')),
    'nodes', json_group_array(DISTINCT COALESCE(node, ''))) AS result_json
FROM counted GROUP BY kind, code ORDER BY COUNT(*) DESC, kind, code
LIMIT json_extract($1, '$.cause_limit')"#,
        verdict = settled_failure_sql!("kind", "last_error_code"),
        unheld = artwork_unheld_sql!("originals"),
        departed = departed_target_sql!("originals"),
        replaced = source_replaced_sql!("originals"),
    )
}

/// Failed analysis requests that never had a job (no `analysis` waiter
/// names them): skip markers, and requests that failed before admission.
/// `subtitle_source` requests are left out: each has its own
/// `subtitle_extract` job (counted under Subtitles), and the analysis
/// reopen refuses that component. Defines the CTE
/// `request_failure(request_id, component, code, target_node_id,
/// updated_at_ms, run_state)`, where `run_state` is that of the
/// newest later request for the same source, component, video identity and
/// target node created since the failure (`retry_analysis_request_admin`
/// makes one, as does any later request), mapped as in [`later_run_ctes`].
/// The engine is not compared, since a retry names the one its target runs
/// now; but a later request still queued under a retired engine, or for a
/// removed target, is no run of anything
/// ([`analysis_request_unclaimable_sql`]) and holds no failure in flight.
/// Failures a
/// later request superseded ([`SUPERSEDING_RUN_STATES_SQL`]: it succeeded,
/// or failed and is counted itself) are left out, and so is one that running
/// again could not help ([`analysis_failure_actionable_sql`], against the live
/// engine digest of each reporting node in `live`, the placeholder or
/// expression for that JSON object).
///
/// [`analysis_failure_actionable_sql`]: super::fragment_index_cluster::analysis_failure_actionable_sql
/// [`analysis_request_unclaimable_sql`]: super::fragment_index_cluster::analysis_request_unclaimable_sql
fn request_failures_cte(live: &str) -> String {
    let actionable =
        super::fragment_index_cluster::analysis_failure_actionable_sql("request", live);
    let unclaimable =
        super::fragment_index_cluster::analysis_request_unclaimable_sql("later", live);
    format!(
        r#"failed_request AS (
  SELECT request.request_id, request.file_id, request.source_size, request.source_mtime,
    request.component, request.video_identity, request.target_node_id, request.updated_at_ms,
    COALESCE(request.last_error_code, 'unknown') AS code
  FROM analysis_requests request WHERE request.state = 'failed'
    AND request.component != 'subtitle_source'
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters linked
      WHERE linked.request_scope = 'analysis' AND linked.request_id = request.request_id)
    AND {actionable}
), request_run AS (
  SELECT failed.request_id AS original_id,
    CASE later.state WHEN 'submitted' THEN 'running' WHEN 'ready' THEN 'succeeded' ELSE later.state END AS run_state,
    later.created_at_ms AS at_ms
  FROM failed_request failed JOIN analysis_requests later ON later.component = failed.component
    AND later.file_id = failed.file_id
    AND later.source_size = failed.source_size AND later.source_mtime = failed.source_mtime
    AND later.created_at_ms >= failed.updated_at_ms
    AND later.video_identity = failed.video_identity AND later.target_node_id = failed.target_node_id
    AND later.request_id != failed.request_id
    AND NOT (later.state = 'queued' AND {unclaimable})
), newest_request_run AS (
  SELECT original_id, run_state, MAX(at_ms) AS at_ms FROM request_run GROUP BY original_id
), request_failure AS (
  SELECT failed.request_id, failed.component, failed.code, failed.target_node_id, failed.updated_at_ms,
    run.run_state
  FROM failed_request failed LEFT JOIN newest_request_run run ON run.original_id = failed.request_id
  WHERE run.run_state IS NULL OR run.run_state NOT IN ('succeeded','failed')
)"#
    )
}

/// Where the overview's statements read the live engines from their one
/// JSON parameter.
const OVERVIEW_LIVE_ENGINES: &str = "json_extract($1, '$.live_engines')";

/// The request ids [`request_causes_sql`] counts, as a subquery for the
/// analysis history's `counted` filter, so a list of a cause's requests
/// holds exactly the requests the cause counts. `live` is the history
/// statement's placeholder for the live engines.
pub(super) fn counted_request_failures_sql(live: &str) -> String {
    let failures = request_failures_cte(live);
    format!("WITH {failures} SELECT request_id FROM request_failure")
}

/// [`request_failures_cte`] by component and code, as request-only
/// [`FailureCause`] rows.
pub(super) fn request_causes_sql() -> String {
    let failures = request_failures_cte(OVERVIEW_LIVE_ENGINES);
    format!(
        r#"WITH {failures}
SELECT json_object('kind', component, 'code', code, 'count', COUNT(*), 'last_ms', MAX(updated_at_ms),
    'retry_pending', SUM(run_state IS NULL OR run_state NOT IN ('queued','running')),
    'retrying', SUM(run_state IS NOT NULL AND run_state IN ('queued','running')),
    'nodes', json_group_array(DISTINCT target_node_id),
    'request_only', json('true')) AS result_json
FROM request_failure GROUP BY component, code ORDER BY COUNT(*) DESC, component, code
LIMIT json_extract($1, '$.cause_limit')"#
    )
}

/// One page of [`request_failures_cte`] rows with code `$.code` and no live
/// later request, oldest first, strictly after the keyset `$.after`; with
/// `$.node_id`, only requests for that target node.
pub(super) fn request_failures_page_sql() -> String {
    let failures = request_failures_cte(OVERVIEW_LIVE_ENGINES);
    format!(
        r#"WITH {failures}
SELECT json_object('request_id', request_id, 'updated_at_ms', updated_at_ms) AS result_json
FROM request_failure
WHERE code = json_extract($1, '$.code')
  AND (run_state IS NULL OR run_state NOT IN ('queued','running'))
  AND (json_extract($1, '$.node_id') IS NULL OR target_node_id = json_extract($1, '$.node_id'))
  AND (json_extract($1, '$.after') IS NULL
    OR updated_at_ms > json_extract($1, '$.after.updated_at_ms')
    OR (updated_at_ms = json_extract($1, '$.after.updated_at_ms')
      AND request_id > json_extract($1, '$.after.request_id')))
ORDER BY updated_at_ms, request_id LIMIT json_extract($1, '$.limit')"#
    )
}

/// The newest later run of one failed or cancelled job (`$.id`); see
/// [`later_run_ctes`].
pub(super) fn latest_run_sql() -> String {
    let runs = later_run_ctes("originals");
    format!(
        r#"WITH originals AS (
  SELECT id, kind, dedupe_key, created_at_ms, updated_at_ms, payload_json FROM background_jobs
  WHERE id = json_extract($1, '$.id') AND state IN ('failed','cancelled')
), {runs}
SELECT json_object('job_id', job_id, 'state', run_state) AS result_json FROM newest_run LIMIT 1"#
    )
}

/// A failed analysis request without a job, for a cause retry's keyset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestFailure {
    pub request_id: String,
    pub updated_at_ms: i64,
}

/// The newest later run of a failed or cancelled job (see
/// [`later_run_ctes`]): its job, once it has one, and its state (`queued`,
/// `running`, `succeeded`, `failed` or `cancelled`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobRetry {
    pub job_id: Option<String>,
    pub state: String,
}

impl JobRetry {
    /// Queued or running: the failure is being retried.
    #[must_use]
    pub fn live(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running")
    }
}

/// The Activity list's state filter: the stored states and four unions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobListState {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
    /// Queued, running and cancelling.
    Active,
    /// Queued jobs the blocked definition ([`BlockedFacts`]) holds.
    Blocked,
    /// Succeeded, failed and cancelled.
    Finished,
    All,
}

impl JobListState {
    /// Queued work lists in claim order; everything else newest first.
    #[must_use]
    pub const fn claim_ordered(self) -> bool {
        matches!(self, Self::Queued | Self::Active | Self::Blocked)
    }
}

/// One page of the Activity list. Every filter is optional.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JobListQuery {
    pub state: Option<JobListState>,
    pub kind: Option<super::background_jobs::JobKind>,
    pub group: Option<String>,
    /// Current owner or execution destination, as `JobQuery::node_id`.
    pub node_id: Option<String>,
    /// Case-insensitive substring of the title, library name or job id.
    pub q: Option<String>,
    /// Normalized `requested_by`.
    pub by: Option<String>,
    /// Exact `last_error_code` (`unknown` matches none recorded).
    pub error_code: Option<String>,
    /// Only rows last updated after this time.
    pub updated_after_ms: Option<i64>,
    /// Keyset continuation for listings ordered by `updated_at_ms DESC, id`
    /// (every state but the claim-ordered ones); rows strictly after it.
    #[serde(default)]
    pub after: Option<JobListCursor>,
    /// Leave out failed or cancelled jobs being retried: their newest later
    /// run ([`later_run_ctes`]) is queued or running.
    #[serde(default)]
    pub without_live_retry: bool,
    /// Leave out failed or cancelled jobs a later run has superseded: their
    /// newest later run succeeded, or failed and is listed itself
    /// ([`SUPERSEDING_RUN_STATES_SQL`]); and copies of artwork nobody holds.
    #[serde(default)]
    pub without_superseded: bool,
    /// Only kinds the administrator retry takes ([`kind_supports_retry`]),
    /// and no settled failure ([`failure_is_settled`]).
    #[serde(default)]
    pub retryable_only: bool,
    pub offset: usize,
    pub limit: usize,
    pub now_ms: i64,
}

/// Why a queued row cannot start: `code` is `root_unreadable`,
/// `target_removed`, `holder_unreachable` or `refused` (see `blocked_sql`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedFacts {
    pub code: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub refused_by: Option<String>,
    #[serde(default)]
    pub suggested_node: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobListRow {
    pub job: super::background_jobs::BackgroundJob,
    pub title: Option<String>,
    pub library: Option<String>,
    pub item_id: Option<i64>,
    pub group: String,
    pub requested_by: String,
    pub front: bool,
    /// The node every claim of this job is placed on: the payload's own
    /// execution node or an administrator's pin.
    #[serde(default)]
    pub target_node_id: Option<String>,
    /// A library scan's oldest pending request's sidecar `waiting_on`.
    pub waiting_on: Option<String>,
    pub blocked: Option<BlockedFacts>,
    /// 1-based claim position among the queued rows matching the filters,
    /// in claim-ordered listings only.
    pub position: Option<i64>,
    /// A failed or cancelled job's newest later run, in listings that can
    /// hold finished rows.
    #[serde(default)]
    pub retry: Option<JobRetry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobListPage {
    pub rows: Vec<JobListRow>,
    /// Rows matching the filters, across all pages.
    pub total: i64,
    pub next_offset: Option<usize>,
}

/// Who asked for a job, from its oldest waiter: `playback` (a viewer's
/// session or playback qualification), `manual` (a user or administrator,
/// or a manual library scan), `schedule` (a scheduled or startup library
/// scan), `discovery` (producers that find work themselves: probes,
/// pre-transcodes, artwork, verification, enhancement scans, targeted
/// library scans), else the waiter's consumer kind as stored.
const REQUESTED_BY_SQL: &str = r#"(SELECT CASE
    WHEN waiter.consumer_kind IN ('media_session','playback_fragment','playback_qualification','native_fel_head') THEN 'playback'
    WHEN waiter.request_scope LIKE 'user:%' OR waiter.consumer_kind = 'admin_retry'
      OR json_extract(intent.input_json, '$.trigger') = 'manual' THEN 'manual'
    WHEN json_extract(intent.input_json, '$.trigger') IN ('scheduled','startup') THEN 'schedule'
    WHEN waiter.consumer_kind IN ('library_work','probe','pretranscode','hot_copy','semantic','artwork',
       'artifact_verify','artifact_repair','dv_title_scan','dv_levels_scan','hdr10plus_generation',
       'audio_equivalence_scan','dv_refit','fel_requalification','metadata','scan')
      THEN 'discovery'
    ELSE waiter.consumer_kind END
  FROM background_job_waiters waiter
  LEFT JOIN background_library_requests intent ON waiter.request_scope = 'library' AND intent.request_id = waiter.request_id
  WHERE waiter.job_id = job.id ORDER BY waiter.created_at_ms, waiter.request_id LIMIT 1)"#;

/// The claim order every node's candidate listing shares: administrator
/// front first, then due before deferred, then rank (priority 3 is urgent),
/// then age. Per-node fairness and scope rotation are left out: they
/// differ by node.
const CLAIM_ORDER_SQL: &str =
    "x_front DESC, (not_before_ms <= json_extract($1, '$.now_ms')) DESC, \
     CASE WHEN priority = 3 THEN 6 ELSE priority * 2 END DESC, created_at_ms, id";

/// The Activity list statement. `front` is the admin-priority membership
/// expression over `job` (`0` while that table is not installed).
/// `run_filters` says the query filters on later runs
/// (`without_live_retry` or `without_superseded`).
///
/// Only a listing that can hold failed or cancelled rows reads their later
/// runs ([`later_run_ctes`]), and only for the rows it needs: with run
/// filters, the failed and cancelled rows that pass every other filter;
/// without them, the failed and cancelled rows of the returned page alone.
/// The live listings (running, queued, blocked) never pay for it.
pub(super) fn job_list_sql(state: Option<JobListState>, front: &str, run_filters: bool) -> String {
    let job_json = super::background_jobs::JOB_JSON;
    let states = match state {
        None | Some(JobListState::All) => "1",
        Some(JobListState::Queued | JobListState::Blocked) => "job.state = 'queued'",
        Some(JobListState::Running) => "job.state = 'running'",
        Some(JobListState::Cancelling) => "job.state = 'cancelling'",
        Some(JobListState::Succeeded) => "job.state = 'succeeded'",
        Some(JobListState::Failed) => "job.state = 'failed'",
        Some(JobListState::Cancelled) => "job.state = 'cancelled'",
        Some(JobListState::Active) => "job.state IN ('queued','running','cancelling')",
        Some(JobListState::Finished) => "job.state IN ('succeeded','failed','cancelled')",
    };
    let blocked_only = if state == Some(JobListState::Blocked) {
        "x_blocked IS NOT NULL"
    } else {
        "1"
    };
    let (order, position) = if state.is_some_and(JobListState::claim_ordered) {
        (
            format!("(state = 'queued'), {CLAIM_ORDER_SQL}"),
            format!(
                "CASE WHEN state = 'queued' THEN ROW_NUMBER() OVER \
                 (PARTITION BY state = 'queued' ORDER BY {CLAIM_ORDER_SQL}) END"
            ),
        )
    } else {
        ("updated_at_ms DESC, id".to_owned(), "NULL".to_owned())
    };
    let group = job_group_sql!("job.kind");
    let blocked = blocked_sql();
    let finished_rows = matches!(
        state,
        None | Some(
            JobListState::All
                | JobListState::Failed
                | JobListState::Cancelled
                | JobListState::Finished
        )
    );
    let originals = |from: &str| {
        format!(
            "originals AS (SELECT id, kind, dedupe_key, created_at_ms, updated_at_ms, payload_json \
             FROM {from} WHERE state IN ('failed','cancelled')), {}",
            later_run_ctes("originals")
        )
    };
    let page = "LIMIT json_extract($1, '$.limit') + 1 OFFSET json_extract($1, '$.offset')";
    // `matching` holds every row the filters keep, with the total and claim
    // position; `paged` is the returned page with its later-run columns.
    let tail = if finished_rows && run_filters {
        format!(
            r#"{originals}, matching AS (
  SELECT filtered.*, run.job_id AS x_retry_job, run.run_state AS x_retry_state,
    COUNT(*) OVER () AS x_total, {position} AS x_position
  FROM filtered LEFT JOIN newest_run run ON run.original_id = filtered.id
  WHERE (json_extract($1, '$.without_live_retry') = 0 OR run.run_state IS NULL
      OR run.run_state NOT IN ('queued','running'))
    AND (json_extract($1, '$.without_superseded') = 0
      OR (COALESCE(run.supersedes, 0) = 0 AND NOT {unheld} AND NOT {departed} AND NOT {replaced}))
), paged AS (SELECT * FROM matching ORDER BY {order} {page})"#,
            originals = originals("filtered"),
            unheld = artwork_unheld_sql!("filtered"),
            departed = departed_target_sql!("filtered"),
            replaced = source_replaced_sql!("filtered"),
        )
    } else if finished_rows {
        format!(
            r#"matching AS (
  SELECT filtered.*, COUNT(*) OVER () AS x_total, {position} AS x_position FROM filtered
), page AS (SELECT * FROM matching ORDER BY {order} {page}), {originals}, paged AS (
  SELECT page.*, run.job_id AS x_retry_job, run.run_state AS x_retry_state
  FROM page LEFT JOIN newest_run run ON run.original_id = page.id
)"#,
            originals = originals("page"),
        )
    } else {
        format!(
            r#"matching AS (
  SELECT filtered.*, NULL AS x_retry_job, NULL AS x_retry_state,
    COUNT(*) OVER () AS x_total, {position} AS x_position FROM filtered
), paged AS (SELECT * FROM matching ORDER BY {order} {page})"#
        )
    };
    format!(
        r#"WITH listed AS (
  SELECT job.*, {front} AS x_front, item.title AS x_title, library.name AS x_library, item.id AS x_item_id,
    {group} AS x_group, {REQUESTED_BY_SQL} AS x_by, {blocked} AS x_blocked, {WAITING_ON_SQL} AS x_waiting_on
  FROM background_jobs job
  {fragment_artifact_join}
  LEFT JOIN files file ON file.id = COALESCE(json_extract(job.payload_json, '$.file_id'), artifact.file_id)
  LEFT JOIN items item ON item.id = file.item_id
  LEFT JOIN libraries library ON library.id = COALESCE(item.library_id, json_extract(job.payload_json, '$.library_id'))
  WHERE {states}
    AND (json_extract($1, '$.kind') IS NULL OR job.kind = json_extract($1, '$.kind'))
    AND (json_extract($1, '$.node_id') IS NULL OR job.owner_node_id = json_extract($1, '$.node_id')
      OR job.target_node_id = json_extract($1, '$.node_id'))
    AND (json_extract($1, '$.error_code') IS NULL
      OR COALESCE(job.last_error_code, 'unknown') = json_extract($1, '$.error_code'))
    AND (json_extract($1, '$.updated_after_ms') IS NULL
      OR job.updated_at_ms > json_extract($1, '$.updated_after_ms'))
    AND (json_extract($1, '$.after') IS NULL
      OR job.updated_at_ms < json_extract($1, '$.after.updated_at_ms')
      OR (job.updated_at_ms = json_extract($1, '$.after.updated_at_ms')
        AND job.id > json_extract($1, '$.after.id')))
    AND (json_extract($1, '$.retryable_only') = 0
      OR (job.kind IN {RETRYABLE_KINDS_SQL} AND NOT {verdict}))
), filtered AS (
  SELECT * FROM listed
  WHERE {blocked_only}
    AND (json_extract($1, '$.group') IS NULL OR x_group = json_extract($1, '$.group'))
    AND (json_extract($1, '$.by') IS NULL OR x_by = json_extract($1, '$.by'))
    AND (json_extract($1, '$.q') IS NULL OR instr(lower(id), lower(json_extract($1, '$.q'))) > 0
      OR instr(lower(COALESCE(x_title, '')), lower(json_extract($1, '$.q'))) > 0
      OR instr(lower(COALESCE(x_library, '')), lower(json_extract($1, '$.q'))) > 0)
), {tail}
SELECT json_object('job', {job_json}, 'title', x_title, 'library', x_library, 'item_id', x_item_id,
    'group', x_group, 'requested_by', COALESCE(x_by, 'unknown'),
    'front', json(CASE WHEN x_front THEN 'true' ELSE 'false' END), 'target_node_id', target_node_id,
    'waiting_on', x_waiting_on, 'blocked', json(x_blocked), 'position', x_position, 'total', x_total,
    'retry', json(CASE WHEN x_retry_state IS NOT NULL
      THEN json_object('job_id', x_retry_job, 'state', x_retry_state) END)) AS result_json
FROM paged ORDER BY {order}"#,
        fragment_artifact_join = fragment_hydration_artifact_join!(),
        verdict = settled_failure_sql!("job.kind", "job.last_error_code"),
    )
}

#[cfg(test)]
mod activity_tests {
    use super::{job_group, JOB_GROUPS, JOB_METRIC_KINDS};

    /// The SQL group expression and [`job_group`] agree for every kind,
    /// and an unknown kind is housekeeping in both.
    #[test]
    fn group_sql_matches_the_rust_mapping_for_every_kind() {
        let connection = rusqlite::Connection::open_in_memory().expect("sqlite");
        let sql = format!("SELECT {}", job_group_sql!("?1"));
        for kind in
            JOB_METRIC_KINDS
                .iter()
                .copied()
                .chain(["future_kind", "dv_future", "subtitle_future"])
        {
            let group: String = connection
                .query_row(&sql, [kind], |row| row.get(0))
                .expect("group");
            assert_eq!(group, job_group(kind), "{kind}");
            assert!(JOB_GROUPS.contains(&group.as_str()), "{kind}");
        }
        assert_eq!(job_group("future_kind"), "housekeeping");
    }

    /// The SQL list of retryable kinds and [`kind_supports_retry`] agree for
    /// every kind.
    #[test]
    fn retryable_kind_sql_matches_the_rust_rule_for_every_kind() {
        let connection = rusqlite::Connection::open_in_memory().expect("sqlite");
        let sql = format!("SELECT ?1 IN {}", super::RETRYABLE_KINDS_SQL);
        for kind in JOB_METRIC_KINDS.iter().copied().chain(["future_kind"]) {
            let retryable: bool = connection
                .query_row(&sql, [kind], |row| row.get(0))
                .expect("retryable");
            assert_eq!(retryable, super::kind_supports_retry(kind), "{kind}");
        }
    }

    /// The SQL settled condition and [`failure_is_settled`] agree
    /// for every kind against each verdict code, another code and none.
    #[test]
    fn settled_failure_sql_matches_the_rust_rule_for_every_kind() {
        let connection = rusqlite::Connection::open_in_memory().expect("sqlite");
        let sql = format!("SELECT {}", settled_failure_sql!("?1", "?2"));
        for kind in JOB_METRIC_KINDS.iter().copied().chain(["future_kind"]) {
            for code in [
                Some("unsupported"),
                Some("source_video_short"),
                Some("source_video_damaged"),
                Some("publication_superseded"),
                Some("index_video_shortfall"),
                Some("index_process_failed"),
                Some("probe_refused"),
                Some("probe_failed"),
                Some("audio_packet_source_invalid"),
                Some("audio_packet_prepare_failed"),
                Some("publication_superseded"),
                Some("pipeline_superseded"),
                Some("source_superseded"),
                Some("source_changed"),
                Some("source_deleted"),
                Some("publication_refused"),
                Some("title_scan_refused"),
                Some("title_scan_failed"),
                None,
            ] {
                let settled: bool = connection
                    .query_row(&sql, rusqlite::params![kind, code], |row| row.get(0))
                    .expect("settled");
                assert_eq!(
                    settled,
                    super::failure_is_settled(kind, code.unwrap_or("")),
                    "{kind} {code:?}"
                );
            }
        }
        assert!(super::failure_is_settled(
            "fragment_index_build",
            "unsupported"
        ));
        assert!(super::failure_is_settled(
            "fragment_index_build",
            "source_video_short"
        ));
        assert!(super::failure_is_settled(
            "fragment_index_build",
            "source_video_damaged"
        ));
        assert!(!super::failure_is_settled(
            "fragment_index_build",
            "index_video_shortfall"
        ));
        assert!(!super::failure_is_settled(
            "fragment_index_build",
            "index_process_failed"
        ));
        assert!(super::failure_is_settled("media_probe", "probe_refused"));
        assert!(!super::failure_is_settled("media_probe", "unsupported"));
        assert!(super::failure_is_settled(
            "audio_packet_prepare",
            "audio_packet_source_invalid"
        ));
        assert!(!super::failure_is_settled(
            "audio_packet_prepare",
            "audio_packet_prepare_failed"
        ));
        assert!(super::failure_is_settled(
            "fragment_index_build",
            "publication_superseded"
        ));
        for code in crate::store::fragment_index_cluster::SUPERSEDED_ANALYSIS_CODES_SQL.split(',') {
            let code = code.trim().trim_matches('\'');
            assert_eq!(
                super::failure_is_settled("fragment_index_build", code),
                code != "source_changed",
                "a build's job follows its request's rule for {code}"
            );
        }
        assert!(!super::failure_is_settled(
            "fragment_index_build",
            "publication_refused"
        ));
        assert!(super::failure_is_settled(
            "dv_title_scan",
            "title_scan_refused"
        ));
        assert!(!super::failure_is_settled(
            "dv_title_scan",
            "title_scan_failed"
        ));
    }

    /// Every stored kind of this binary is a metric kind, so the test above
    /// covers the whole closed registry.
    #[test]
    fn metric_kinds_are_every_job_kind() {
        for kind in JOB_METRIC_KINDS {
            serde_json::from_value::<crate::store::background_jobs::JobKind>(
                serde_json::Value::String(kind.to_owned()),
            )
            .expect(kind);
        }
    }
}
