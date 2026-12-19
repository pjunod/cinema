//! Indexes that keep subtitle translation scheduling proportional to live
//! work rather than to translation history. Both backends install the same
//! two statements: standalone SQLite as migrations v163 and v164, Hiqlite
//! through an idempotent install step. Neither statement names an index in
//! query text, so a voter that has not installed them yet plans the same rows
//! the slow way instead of failing to prepare.
//!
//! Neither name starts with `subtitle_translation_`: every published binary
//! verifies the exact catalogue under that prefix
//! (`subtitle_translation_schema::SHAPE_SQL`), and would refuse a database
//! carrying an index it does not know there.

/// Live operations, in finish-slot order. `finish_slots!` drives from this
/// covering partial index and seeks each demand by primary key, so its work
/// tracks live operations. Before, it scanned every finish demand ever made:
/// demands are kept after completion for settlement, the completed-track read
/// and `finish_requested`. The `WHERE` is the slot query's operation filter
/// verbatim, which lets SQLite prove the index applies without statistics.
pub(crate) const LIVE_OPERATIONS_INDEX: &str = "CREATE INDEX live_subtitle_translation_operations ON subtitle_translation_operations(created_at_ms,id,stopped,state) WHERE stopped=0 AND state NOT IN ('failed','complete')";

/// Subtitle preparation and range jobs by the operation their payload names.
/// The stop, retry and retarget triggers cancel an operation's active jobs
/// with exactly this kind filter and payload expression, so the committed
/// trigger text uses the index unchanged. Before, those replicated updates
/// walked every subtitle job by kind, which grows with all translation
/// history. Other job kinds pay only the `WHERE` check on write.
pub(crate) const JOB_OPERATION_INDEX: &str = "CREATE INDEX background_jobs_subtitle_operation ON background_jobs(COALESCE(json_extract(payload_json,'$.operation_id'),json_extract(payload_json,'$.recipe.operation_id')),state) WHERE kind IN ('subtitle_translation_prepare','subtitle_translation_range')";

/// Both indexes, in migration order, for the replicated install step.
#[cfg(feature = "hiqlite-store")]
pub(crate) const INDEXES: [&str; 2] = [LIVE_OPERATIONS_INDEX, JOB_OPERATION_INDEX];
