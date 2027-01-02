//! Common durable-work identities and ownership contract.
//!
//! A request, a computation, an execution attempt and its immutable output
//! have different identities. In particular a retry must never manufacture
//! a new claim ID after a write acknowledgement is lost.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::background_jobs_copy_output::PUBLISH_COPY_OUTPUT_SQL;
pub use super::background_jobs_copy_output::{
    CopyOutputJobOutput, EncodedOutputPublicationRecord, PublishCopyOutputJob,
    PublishEncodedOutputJob,
};
pub use super::background_jobs_delivery::{
    hydration_identity, DeliveryIntent, JobWaiter, WaiterCursor, WaiterPage, WaiterQuery,
};
use super::background_jobs_delivery::{DELIVERIES_SQL, WAITERS_SQL};
pub use super::background_jobs_domain::BindLibraryJob;
use super::background_jobs_fragment::PUBLISH_FRAGMENT_SQL;
pub use super::background_jobs_fragment::{FragmentJobFailure, PublishFragmentJob};
pub use super::background_jobs_fragment_admission::{
    EnqueueFragmentJob, FRAGMENT_REPAIR_WINDOW_MS,
};
pub use super::background_jobs_library::{
    CompleteLibraryWork, LibraryWorkQuery, LibraryWorkRecord, NewLibraryWork,
};
use super::background_jobs_maintenance::{CANCEL_WAITER_SQL, MAINTENANCE_NEEDED, MAINTENANCE_SQL};
pub use super::background_jobs_migration::JobMigrationStatus;
pub use super::background_jobs_observation::{
    analysis_lane_draining_sql, failure_is_settled, job_drain_key, job_group, job_pause_key,
    kind_supports_retry, summarize_activity, ActivitySummary, BlockedFacts, CauseActivity,
    FailureCause, FinishedActivity, FinishedAttempt, GroupActivity, GroupState, JobChurn,
    JobListCursor, JobListPage, JobListQuery, JobListRow, JobListState, JobOverviewObservation,
    JobRetry, KindAttemptWindow, KindQueueObservation, NodeJobCount, RequestFailure, ScanTotals,
    JOB_CAUSE_WINDOW_MS, JOB_CHURN_WINDOW_MS, JOB_FINISHED_WINDOW_MS, JOB_GROUPS,
    JOB_PACE_WINDOW_MS,
};
use super::background_jobs_observation::{
    causes_sql, job_list_sql, job_paused_sql, kind_queue_sql, latest_run_sql, request_causes_sql,
    request_failures_page_sql, ATTEMPTS_SQL, ATTEMPT_WINDOW_SQL, COUNTS_SQL, LABELS_SQL,
    NODE_COMPLETIONS_SQL, SCAN_TOTALS_JOBS, SCAN_TOTALS_SQL,
};
pub use super::background_jobs_observation::{
    BackgroundJobMetrics, JobAttemptObservation, JobCount, JobLabel, NodeJobCompletions,
    SourceIoHolder, ARTWORK_NOT_HELD, JOB_METRIC_KINDS, JOB_METRIC_SLOTS, JOB_METRIC_STATES,
    JOB_PROCESSING_WINDOW_MS, SOURCE_LEASE_KINDS,
};
pub use super::background_jobs_offline::JoinOfflineJob;
use super::background_jobs_publication::PUBLISH_TRANSCODE_SQL;
pub use super::background_jobs_publication::{
    JobPublishOutcome, PublishTranscodeJob, TranscodeJobOutput,
};
pub use super::copy_index_v3::PublishCopyIndexV3;
pub use super::copy_index_v3::QuarantineCopyIndexV3Head;
use crate::error::StoreError;

/// First SQLite schema containing this queue; stable across later migrations.
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 71;

pub const JOB_LEASE_MS: i64 = 30_000;
pub const JOB_RENEW_INTERVAL_MS: i64 = 10_000;
/// How long past its lease expiry a running job stays untouched by the
/// expired-lease sweep. Each node sweeps with its own clock, so the margin
/// absorbs clock skew between the owner and the sweeper and store latency
/// on a renewal: six renewal intervals and twice the lease beyond the
/// moment a healthy owner would have renewed. It equals
/// `SOURCE_LEASE_GRACE_MS` only so a swept job's last reader has usually
/// stopped counting on the sweeper's clock; safety does not depend on it,
/// because the sweep admits nothing.
pub const EXPIRED_LEASE_SWEEP_GRACE_MS: i64 = 60_000;
const _: () = assert!(EXPIRED_LEASE_SWEEP_GRACE_MS >= super::source_leases::SOURCE_LEASE_GRACE_MS);
pub const CLAIM_RESOLUTION_WINDOW_MS: i64 = 120_000;
pub const REQUEST_RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
pub const MAX_ACTIVE_JOBS: usize = 4_096;
pub const FOREGROUND_RESERVED_JOBS: usize = 256;
pub const MAX_RETAINED_JOBS: usize = 10_000;
pub const MAX_WAITERS: usize = 16_384;
pub const MAX_USER_WAITERS: usize = 128;
pub const MAX_ATTEMPTS: usize = 40_000;
pub const RESOLVED_ATTEMPT_HISTORY: usize = 16;
pub const MAX_PAGE_SIZE: usize = 128;
/// Receipt pressure. Admission refuses at `MAX_WAITERS` rows of
/// `background_job_waiters` counting settled receipts, and ordinary
/// retirement waits the seven-day window, so one busy day of finished work
/// closes the queue a second way (the first, retained job rows, is v63).
/// Within eight pages of the cap, upkeep compacts the oldest terminal
/// internal receipts a page per pass — never a user-scoped or
/// identity-retaining receipt, nor one whose job is still active. The SQL
/// carries the literal; `receipt_pressure_literals_match_constants` pins it.
pub const WAITERS_PRESSURE: usize = MAX_WAITERS - 8 * MAX_PAGE_SIZE;
pub const MAX_RENEW_BATCH: usize = 64;
pub const MAX_PAYLOAD_BYTES: usize = 16 * 1_024;
pub const MAX_CHECKPOINT_BYTES: usize = 4 * 1_024;

pub(crate) const SCHEMA: &str = include_str!("background_jobs_schema.sql");

// Settled history is evicted under pressure rather than refusing new work;
// this migration replaces the enqueue and upkeep triggers. See the file's
// header for the failure it answers.
pub(crate) const RETENTION_SCHEMA: &str = include_str!("background_jobs_retention.sql");
/// Replicated v64 / SQLite v86: the maintenance trigger with receipt
/// pressure (see `WAITERS_PRESSURE`).
pub(crate) const RECEIPT_PRESSURE_SCHEMA: &str =
    include_str!("background_jobs_receipt_pressure.sql");
/// Replicated v65 / SQLite v87: exact viewer interest and source reservations.
pub(crate) const VIEWER_ANALYSIS_SCHEMA: &str = include_str!("background_jobs_viewer_analysis.sql");
/// Replicated v71 / SQLite v95: source cancellation for full copy preparation.
pub(crate) const COPY_OUTPUT_SCHEMA: &str = include_str!("background_jobs_copy_output.sql");
/// Replicated v73 / SQLite v97, following candidate-recovery v72/v96.
pub(crate) const ENCODED_OUTPUT_SCHEMA: &str = include_str!("background_jobs_encoded_output.sql");
/// The SQLite schema [`ENCODED_OUTPUT_SCHEMA`] lands at; `sqlite::MIGRATIONS`
/// asserts at compile time that this entry is exactly that schema.
pub(crate) const ENCODED_OUTPUT_SQLITE_SCHEMA: i64 = 97;

// Scheduled full-library ticks reuse an equivalent pending request inside this
// same admission statement. Reads on individual schedulers cannot deduplicate
// competing voters, and terminal receipts must not suppress the next scan.
// A library offer (`library_offer_interval_ms`), which every node repeats until
// its result is visible, also reuses a finished request made within that
// interval: the cluster runs it once per interval, not once per node.
// Both backends execute the same admission statement and schema trigger.
// The returned snapshot is the verdict that authorized the mutation, not a
// follow-up read which might observe a different concurrent request.
// These single-row stages must remain materialized: flattening the repeated
// verdict fields duplicates correlated subqueries into tens of thousands of
// planner operations, making migration and ordinary admission needlessly slow.
// Both ingress and first-claim SQL use the same atomic configuration predicates.
// Typed EXCEPT compares this flat legacy Settings document semantically, retaining
// missing-field defaults while refusing nulls, duplicates, unknown fields and drift.
macro_rules! subtitle_managed_admission { () => { r#"EXISTS (SELECT 1 FROM settings managed JOIN settings legacy ON legacy.key='subtitles.transcription.config'
 WHERE managed.key='subtitles.transcription.managed.v1'
 AND CASE WHEN json_valid(managed.value) AND json_valid(legacy.value) THEN
 json_type(managed.value)='object' AND json_extract(managed.value,'$.version')=1
 AND json_extract(managed.value,'$.mode')='managed' AND json_type(managed.value,'$.enabled')='true'
 AND json_type(legacy.value)='object' AND json_type(managed.value,'$.legacy_snapshot')='object'
 AND (SELECT count(*) FROM json_each(legacy.value))=(SELECT count(DISTINCT key) FROM json_each(legacy.value))
 AND NOT EXISTS (SELECT 1 FROM json_each(legacy.value) field WHERE field.key NOT IN ('enabled','interval_mins','command','model_path','language')
  OR (field.key='enabled' AND field.type NOT IN ('true','false'))
  OR (field.key='interval_mins' AND (field.type!='integer' OR field.value<0 OR field.value>4294967295))
  OR (field.key IN ('command','model_path','language') AND field.type!='text'))
 AND NOT EXISTS (SELECT key,value,type FROM json_each(json_patch('{"enabled":false,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"}',legacy.value))
  EXCEPT SELECT key,value,type FROM json_each(json_patch('{"enabled":false,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"}',json_extract(managed.value,'$.legacy_snapshot'))))
 AND NOT EXISTS (SELECT key,value,type FROM json_each(json_patch('{"enabled":false,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"}',json_extract(managed.value,'$.legacy_snapshot')))
  EXCEPT SELECT key,value,type FROM json_each(json_patch('{"enabled":false,"interval_mins":0,"command":"whisper-cli","model_path":"","language":"en"}',legacy.value)))
 ELSE 0 END)"# }; }
pub(super) use subtitle_managed_admission;
macro_rules! subtitle_advanced_admission { () => { r#"EXISTS (SELECT 1 FROM settings legacy WHERE legacy.key='subtitles.transcription.config'
 AND CASE WHEN json_valid(legacy.value) THEN json_type(legacy.value)='object' AND json_type(legacy.value,'$.enabled')='true' ELSE 0 END)
 AND NOT EXISTS (SELECT 1 FROM settings managed WHERE managed.key='subtitles.transcription.managed.v1'
 AND CASE WHEN json_valid(managed.value) THEN json_extract(managed.value,'$.version') IS NOT 1 OR json_extract(managed.value,'$.mode') IS NOT 'advanced' ELSE 1 END)"# }; }

// Translation admission linearizes saved disable, Stop, source revision and
// shared live demand with the ordinary queue transaction. One viewer's seek
// does not cancel another viewer's still-live interest in the same core.
macro_rules! text_admission {
    // `admin_user_id` is the requesting user (the field name predates AI
    // subtitles opening to every user). Model setup is an admin's, or the
    // node's own self-install (`admin_user_id` 0); a translation needs that
    // user to exist and to be an admin or allowed by `subtitles.ai.v1`.
    // Scheduled jobs use actor 0 under the saved ahead-of-time setting.
    ($payload:literal, $now:literal) => { concat!(r#"((json_extract("#,$payload,r#",'$.kind')='subtitle_text_model_operation'
    AND (json_extract("#,$payload,r#",'$.admin_user_id')=0 OR EXISTS(SELECT 1 FROM users WHERE id=json_extract("#,$payload,r#",'$.admin_user_id') AND is_admin=1))) OR (
    json_extract("#,$payload,r#",'$.kind')!='subtitle_text_model_operation'
    AND ((json_extract("#,$payload,r#",'$.admin_user_id')=0 AND EXISTS(SELECT 1 FROM settings ai_schedule WHERE ai_schedule.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_schedule.value) THEN json_extract(ai_schedule.value,'$.version')=1 AND json_type(ai_schedule.value,'$.ahead_of_time')='true' ELSE 0 END)
      AND NOT EXISTS(SELECT 1 FROM subtitle_translation_schedule_exclusions skip WHERE skip.file_id=json_extract("#,$payload,r#",'$.file_id')
        AND skip.source_size=json_extract("#,$payload,r#",'$.source_size') AND skip.source_mtime=json_extract("#,$payload,r#",'$.source_mtime')))
    OR EXISTS(SELECT 1 FROM users WHERE id=json_extract("#,$payload,r#",'$.admin_user_id') AND (is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))))
    AND EXISTS(SELECT 1 FROM files WHERE id=json_extract("#,$payload,r#",'$.file_id') AND size=json_extract("#,$payload,r#",'$.source_size') AND mtime=json_extract("#,$payload,r#",'$.source_mtime') AND probe_json IS NOT NULL)
    AND EXISTS(SELECT 1 FROM settings WHERE key='subtitles.ai.v1' AND CASE WHEN json_valid(value) THEN json_extract(value,'$.version')=1 AND json_type(value,'$.translate_text')='true' ELSE 0 END)))"#) };
}

// A detached finish keeps its receipt. Live requests get the user's slots
// first, then the oldest distinct pending finishes can spend any spare slots.
macro_rules! text_finish_fits_user_budget {
    ($now:literal) => {
        concat!(
            "(",
            $crate::store::ai_subtitles::active_ai_work!("u.id", $now, "NULL", "admitted_waiter.job_id"),
            r#"+(SELECT count(DISTINCT earlier.job_id)
      FROM background_job_waiters earlier JOIN background_jobs earlier_job ON earlier_job.id=earlier.job_id
      WHERE earlier.request_scope=admitted_waiter.request_scope
        AND earlier.consumer_kind='subtitle_text_finish' AND earlier.state='pending'
        AND (earlier.deadline_ms IS NULL OR earlier.deadline_ms>"#, $now, r#")
        AND earlier.job_id!=admitted_waiter.job_id
        AND earlier_job.state IN ('queued','running','cancelling')
        AND (earlier.created_at_ms,earlier.job_id)<(admitted_waiter.created_at_ms,admitted_waiter.job_id)
        AND NOT EXISTS(SELECT 1 FROM background_job_waiters live
          WHERE live.request_scope=earlier.request_scope AND live.job_id=earlier.job_id
            AND live.consumer_kind='subtitle_text_translation' AND live.state='pending'
            AND (live.deadline_ms IS NULL OR live.deadline_ms>"#, $now, r#")))<2)"#
        )
    };
}
pub(super) use text_finish_fits_user_budget;

// Claims and publications authorize the waiter still asking for this work.
// The producer payload continues to identify its exact local input and engine.
macro_rules! text_worker_admission {
    ($payload:literal, $now:literal, $job:literal) => { concat!(r#"
    EXISTS(SELECT 1 FROM files WHERE id=json_extract("#,$payload,r#",'$.file_id')
      AND size=json_extract("#,$payload,r#",'$.source_size') AND mtime=json_extract("#,$payload,r#",'$.source_mtime')
      AND probe_json IS NOT NULL)
    AND EXISTS(SELECT 1 FROM settings WHERE key='subtitles.ai.v1' AND CASE WHEN json_valid(value)
      THEN json_extract(value,'$.version')=1 AND json_type(value,'$.translate_text')='true' ELSE 0 END)
    AND EXISTS(SELECT 1 FROM background_job_waiters admitted_waiter WHERE admitted_waiter.job_id="#,$job,r#"
      AND admitted_waiter.consumer_kind IN ('subtitle_text_translation','subtitle_text_finish') AND admitted_waiter.state='pending'
      AND (admitted_waiter.deadline_ms IS NULL OR admitted_waiter.deadline_ms>"#,$now,r#")
      AND ((admitted_waiter.request_scope='subtitle-text-user:0' AND EXISTS(SELECT 1 FROM settings ai_schedule
        WHERE ai_schedule.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_schedule.value)
          THEN json_extract(ai_schedule.value,'$.version')=1 AND json_type(ai_schedule.value,'$.ahead_of_time')='true' ELSE 0 END)
        AND NOT EXISTS(SELECT 1 FROM subtitle_translation_schedule_exclusions skip
          WHERE skip.file_id=json_extract("#,$payload,r#",'$.file_id')
            AND skip.source_size=json_extract("#,$payload,r#",'$.source_size')
            AND skip.source_mtime=json_extract("#,$payload,r#",'$.source_mtime')))
        OR EXISTS(SELECT 1 FROM users u WHERE u.id=CAST(substr(admitted_waiter.request_scope,20) AS INTEGER)
          AND admitted_waiter.request_scope='subtitle-text-user:' || u.id
          AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1'
            AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1
              AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
          AND (u.is_admin=1 OR admitted_waiter.consumer_kind='subtitle_text_translation' OR "#,
            $crate::store::background_jobs::text_finish_fits_user_budget!($now), r#"))))"#) };
}
pub(super) use text_worker_admission;

// Text workers can share a logical request across actors and architectures.
// Keep the chosen job's full payload for claims, partials and provenance.
macro_rules! text_recipe {
    ($payload:literal) => {
        concat!(
            "json_remove(",
            $payload,
            ",'$.kind','$.admin_user_id','$.target_node_id','$.engine_sha256')"
        )
    };
}

// The advisory quota read and authoritative enqueue must choose the same producer.
macro_rules! text_join_job {
    () => { concat!(r#"(SELECT id FROM background_jobs
      WHERE json_extract(body, '$.payload.kind') IN ('subtitle_text_translate','subtitle_text_translate_artifact')
        AND kind IN ('subtitle_text_translate','subtitle_text_translate_artifact')
        AND state IN ('queued','running')
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.' || background_jobs.target_node_id)
        AND (target_node_id=json_extract(body,'$.payload.target_node_id')
          OR (state='running' AND lease_expires_ms>json_extract(body,'$.now_ms'))
          OR (state='queued' AND updated_at_ms>json_extract(body,'$.now_ms')-30000))
        AND "#,
    $crate::store::background_jobs::text_recipe!("payload_json"),
    "=",
    $crate::store::background_jobs::text_recipe!("json_extract(body,'$.payload')"),
    r#"
      ORDER BY CASE state WHEN 'running' THEN 0 ELSE 1 END, created_at_ms, id LIMIT 1)"#) };
}
pub(super) use {text_join_job, text_recipe};

macro_rules! translation_admission {
    ($payload:literal,$now:literal,$job:literal) => { translation_admission!($payload,$now,$job,"0") };
    ($payload:literal,$now:literal,$job:literal,$fence:literal) => {
        translation_admission!(@current,$payload,$now,$job,$fence,
            concat!("(EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id AND ",
                super::subtitle_translation_read::finish_has_slot!(), ") OR "),")")
    };
    (@current,$payload:literal,$now:literal,$job:literal,$fence:literal,$finish:expr,$finish_close:literal) => { concat!(r#"EXISTS (SELECT 1 FROM subtitle_translation_operations op JOIN files f ON f.id=op.file_id
      JOIN settings config ON config.key='subtitles.ai.v1'
      WHERE op.id=COALESCE(json_extract("#,$payload,r#",'$.operation_id'),json_extract("#,$payload,r#",'$.recipe.operation_id'))
      AND op.operation_epoch=COALESCE(json_extract("#,$payload,r#",'$.operation_epoch'),json_extract("#,$payload,r#",'$.recipe.operation_epoch'))
      AND op.stopped=0 AND op.state NOT IN ('failed','stopped','complete')
      AND op.target_node_id=json_extract("#,$payload,r#",'$.target_node_id')
      AND ((json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' AND op.preparation_job_id="#,$job,r#")
        OR (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_range'
          AND op.preparation_job_id=json_extract("#,$payload,r#",'$.producer_preparation_job_id')))
      AND f.id=json_extract("#,$payload,r#",'$.file_id') AND f.probe_json IS NOT NULL
      AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
      AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
        AND json_type(config.value,'$.from_audio')='true' ELSE 0 END
      AND "#,$finish,r#"EXISTS (SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
        WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
        AND d.expires_at_ms>"#,$now,r#" AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
        AND (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' OR
        json_extract("#,$payload,r#",'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)
        AND CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
        OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities continuity
          WHERE continuity.job_id="#,$job,r#" AND continuity.fence="#,$fence,r#"
          AND continuity.demand_id=d.id AND continuity.continuity_id=d.continuity_id)))"#,$finish_close,r#"
      AND (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' OR
        (op.asset_id=json_extract("#,$payload,r#",'$.recipe.asset_id') AND EXISTS (
          SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.retired_at_ms IS NULL
          AND a.source_json=op.source_json AND a.profile_json=op.profile_json))))"#) };
    (@viewer current,$payload:literal,$now:literal,$job:literal,$fence:literal) => {
        translation_admission!(@current,$payload,$now,$job,$fence,"","")
    };
    // Preserve the literal predicate of the published v140/v141 catalogue.
    (@viewer published,$payload:literal,$now:literal,$job:literal,$fence:literal) => { concat!(r#"EXISTS (SELECT 1 FROM subtitle_translation_operations op JOIN files f ON f.id=op.file_id
      JOIN settings config ON config.key='subtitles.translation.config.v1'
      WHERE op.id=COALESCE(json_extract("#,$payload,r#",'$.operation_id'),json_extract("#,$payload,r#",'$.recipe.operation_id'))
      AND op.operation_epoch=COALESCE(json_extract("#,$payload,r#",'$.operation_epoch'),json_extract("#,$payload,r#",'$.recipe.operation_epoch'))
      AND op.stopped=0 AND op.state NOT IN ('failed','stopped','complete')
      AND op.target_node_id=json_extract("#,$payload,r#",'$.target_node_id')
      AND ((json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' AND op.preparation_job_id="#,$job,r#")
        OR (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_range'
          AND op.preparation_job_id=json_extract("#,$payload,r#",'$.producer_preparation_job_id')))
      AND f.id=json_extract("#,$payload,r#",'$.file_id') AND f.probe_json IS NOT NULL
      AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
      AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
        AND json_type(config.value,'$.enabled')='true' ELSE 0 END
      AND EXISTS (SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
        WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
        AND d.expires_at_ms>"#,$now,r#" AND u.is_admin=1
        AND (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' OR
        json_extract("#,$payload,r#",'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)
        AND CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
        OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities continuity
          WHERE continuity.job_id="#,$job,r#" AND continuity.fence="#,$fence,r#"
          AND continuity.demand_id=d.id AND continuity.continuity_id=d.continuity_id)))
      AND (json_extract("#,$payload,r#",'$.kind')='subtitle_translation_prepare' OR
        (op.asset_id=json_extract("#,$payload,r#",'$.recipe.asset_id') AND EXISTS (
          SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.retired_at_ms IS NULL
          AND a.source_json=op.source_json AND a.profile_json=op.profile_json))))"#) };
}

// Source capacity (source-lease plan steps 3 and 4). Every claim path reads
// these same texts: `CLAIM_SQL` through the macros, everything formatted at
// run time through `source_leases::{foreground_window, source_holders,
// maintenance_reader}`, which format these macros. `$node` and `$now` are SQL
// expressions; playback is never counted, only its window refuses.

/// Live demand on job `$job`. A server finish demand is maintenance.
/// A held job can use viewer continuity for its fence; a new claim cannot.
macro_rules! live_job_interest {
    ($job:literal, $fence:literal, $now:literal, $admission:ident) => { concat!(r#"EXISTS (SELECT 1 FROM background_job_waiters interest
          WHERE interest.job_id = "#, $job, r#"
            AND interest.state IN ('pending','awaiting_hydration')
            AND (interest.deadline_ms IS NULL OR interest.deadline_ms > "#, $now, r#")
            AND (interest.consumer_kind IN ('playback_fragment','playback_qualification')
              OR (interest.consumer_kind = 'background_delivery' AND EXISTS (
                  SELECT 1 FROM background_job_waiters viewer
                  WHERE viewer.job_id = interest.consumer_ref
                    AND viewer.target_node_id = interest.target_node_id
                    AND viewer.consumer_kind = 'playback_fragment'
                    AND viewer.state IN ('pending','awaiting_hydration')
                    AND viewer.deadline_ms > "#, $now, r#"))
              OR (interest.consumer_kind IN ('subtitle_translation','subtitle_translation_range') AND EXISTS (
                  SELECT 1 FROM background_jobs live_range WHERE live_range.id=interest.job_id
                    AND ((interest.consumer_kind='subtitle_translation_range' AND live_range.kind='subtitle_translation_range')
                      OR (interest.consumer_kind='subtitle_translation' AND live_range.kind='subtitle_translation_prepare')) AND ("#,
    translation_admission!(@viewer $admission, "live_range.payload_json", $now, "live_range.id", $fence),
    r#")))
              OR (interest.consumer_kind = 'subtitle_source' AND EXISTS (
                  SELECT 1 FROM analysis_requests request
                  WHERE request.request_id = interest.consumer_ref
                    AND request.component = 'subtitle_source'
                    AND request.trigger = 'playback'
                    AND request.state IN ('queued','running')))))"#) };
}

/// Lease `held` still holds source capacity at `$now`.
macro_rules! lease_counted {
    ($now:literal) => {
        concat!(
            "(held.owner_kind!='playback' AND held.phase!='paused' AND held.expires_at_ms>",
            $now,
            "-60000)"
        )
    };
}

/// Lease `held` serves live demand: a job with live interest, or an analysis
/// a viewer is waiting on. Read attestations and offline packages never do.
macro_rules! lease_live {
    ($now:literal, $admission:ident) => { concat!("((held.owner_kind='job' AND ",
        live_job_interest!("held.work_id", "live_range.fence", $now, $admission),
        ") OR (held.owner_kind='analysis' AND EXISTS (SELECT 1 FROM background_job_waiters viewer WHERE viewer.request_scope='playback-analysis' AND viewer.job_id=held.work_id AND viewer.state='pending' AND viewer.deadline_ms>", $now, ")))") };
}

/// One catalogue expression supplies both root budgets and explicitly
/// configured aggregate-domain caps. NULL means no aggregate cap.
macro_rules! source_resource_readers {
    ($key:literal) => {
        concat!(
            "(SELECT readers FROM source_lease_limits WHERE resource_key=",
            $key,
            ")"
        )
    };
}
/// Current keys are derived once by the catalogue, including exact root
/// selection and any optional aggregate domain.
macro_rules! source_file_resources {
    ($file:literal) => {
        concat!(
            "SELECT resource_key FROM source_lease_file_resources WHERE file_id=",
            $file
        )
    };
}
/// A pre-upgrade holder without root keys conservatively overlaps a root
/// through its old domain (or its generic unknown source).
macro_rules! source_lease_matches {
    ($key:literal) => { concat!(
      "EXISTS(SELECT 1 FROM source_lease_effective_resources held_key WHERE held_key.lease_id=held.lease_id AND (held_key.resource_key=", $key,
      " OR (substr(", $key, ",1,15)='source_io:root/' AND NOT EXISTS(SELECT 1 FROM source_lease_effective_resources rooted WHERE rooted.lease_id=held.lease_id AND substr(rooted.resource_key,1,15)='source_io:root/') AND (held_key.resource_key='source_io' OR held_key.resource_key IN(SELECT resource_key FROM source_lease_root_resources WHERE root_key=", $key, ")))))") };
}

/// A playback lease overlapping `$key` is outside its permission window:
/// live and not permitting, or just lapsed (within the grace) while its
/// source was still being read. Any node, as v1.
macro_rules! claim_foreground_window {
    ($key:literal, $now:literal) => {
        concat!(
            "EXISTS(SELECT 1 FROM source_lease_permissions fg WHERE (fg.resource_key=",
            $key,
            " OR fg.resource_key='source_io' OR ",
            $key,
            "='source_io') AND ((fg.expires_at_ms>",
            $now,
            " AND COALESCE(fg.permits_through_ms,0)<=",
            $now,
            ") OR (fg.expires_at_ms<=",
            $now,
            " AND fg.expires_at_ms>",
            $now,
            "-60000 AND fg.source_quiescent=0)))"
        )
    };
}

/// A viewer's read-preparation lease (title detail, predicted resume,
/// subtitle read attestation) overlapping `$key` has live authority. Analysis
/// and jobs yield to it as they do to playback. Only live authority counts —
/// no grace — so an unsettled or stuck preparation cannot hold them back.
macro_rules! claim_preparation_window {
    ($key:literal, $now:literal) => {
        concat!(
            "EXISTS(SELECT 1 FROM source_leases prep JOIN source_lease_effective_resources prep_key ",
            "ON prep_key.lease_id=prep.lease_id WHERE prep.owner_kind='lease' AND prep.phase!='paused' ",
            "AND prep.expires_at_ms>",
            $now,
            " AND (prep_key.resource_key=",
            $key,
            " OR prep_key.resource_key='source_io' OR ",
            $key,
            "='source_io'))"
        )
    };
}

/// Every slot of this root (or explicitly limited aggregate domain) is
/// taken. A generic legacy key uses the bounded node-local fallback.
macro_rules! claim_source_holders {
    ($key:literal, $node:literal, $now:literal) => {
        claim_source_holders!($key, $node, $now, "")
    };
    ($key:literal, $node:literal, $now:literal, $extra:expr) => {
        concat!(
            "((",
            $key,
            "='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE held.node_id=",
            $node,
            " AND ",
            lease_counted!($now),
            $extra,
            ")>=",
            source_resource_readers!($key),
            "+1) OR (",
            $key,
            "!='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE ",
            source_lease_matches!($key),
            " AND ",
            lease_counted!($now),
            $extra,
            ")>=",
            source_resource_readers!($key),
            "+1))"
        )
    };
}
/// Maintenance uses two slots per root by default and leaves one for live
/// demand. No implicit node-wide or aggregate-domain cap joins those roots.
macro_rules! claim_maintenance_reader {
    ($key:literal, $node:literal, $now:literal, $admission:ident) => {
        claim_maintenance_reader!($key, $node, $now, $admission, "")
    };
    ($key:literal, $node:literal, $now:literal, $admission:ident, $extra:expr) => {
        concat!(
            "((",
            $key,
            "='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE held.node_id=",
            $node,
            " AND ",
            lease_counted!($now),
            $extra,
            " AND NOT ",
            lease_live!($now, $admission),
            ")>=",
            source_resource_readers!($key),
            ") OR (",
            $key,
            "!='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE ",
            source_lease_matches!($key),
            " AND ",
            lease_counted!($now),
            $extra,
            " AND NOT ",
            lease_live!($now, $admission),
            ")>=",
            source_resource_readers!($key),
            "))"
        )
    };
}

// Seek each distinct kind, then seek its newest row by kind and dedupe key.
// The winner across kinds must be known before testing cache-repair eligibility.
macro_rules! latest_job_for_dedupe {
    ($key:literal) => {
        concat!(
            "WITH RECURSIVE kinds(kind) AS (
               SELECT MIN(kind) FROM background_jobs
               UNION ALL
               SELECT (SELECT MIN(kind) FROM background_jobs WHERE kind > kinds.kind)
               FROM kinds WHERE kinds.kind IS NOT NULL
             )
             SELECT winner.id FROM kinds
             JOIN background_jobs winner ON winner.id = (
               SELECT id FROM background_jobs WHERE kind = kinds.kind AND dedupe_key = ",
            $key,
            " ORDER BY created_at_ms DESC, id DESC LIMIT 1)
             ORDER BY winner.created_at_ms DESC, winner.id DESC LIMIT 1"
        )
    };
}

pub(super) const CACHE_REPAIR_PREDECESSOR_SQL: &str = concat!(
    "SELECT json_object('id', original.id, 'created_at_ms', original.created_at_ms) AS result_json
     FROM background_jobs original WHERE original.id = (",
    latest_job_for_dedupe!("json_extract($1, '$.dedupe_key')"),
    ")
       AND original.kind = 'transcode_prepare' AND original.payload_version = 1 AND original.state = 'succeeded'
       AND json_valid(original.result_ref) AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations location
         WHERE location.recipe_hash = CASE WHEN json_valid(original.result_ref) THEN json_extract(original.result_ref, '$.recipe_hash') END
           AND location.complete = 1)"
);

pub(super) const ENQUEUE_SQL: &str = concat!(
    r#"
WITH provided AS (SELECT json($1) AS body), input AS MATERIALIZED (
 SELECT CASE WHEN EXISTS (SELECT 1 FROM background_predictions WHERE state = 'pending'
   AND request_id = COALESCE(json_extract(body,'$.subtitle_request.request_id'),json_extract(body,'$.analysis_request.request_id')))
 THEN json_set(body, '$.request.deadline_ms', (SELECT expires_ms FROM background_predictions
   WHERE request_id = COALESCE(json_extract(body,'$.subtitle_request.request_id'),json_extract(body,'$.analysis_request.request_id'))),
   '$.request.retain_identity', json('false')) ELSE body END AS body FROM provided
), request AS MATERIALIZED (
 SELECT CASE WHEN json_extract(body, '$.artwork_demand') = 1 THEN json_set(body, '$.request.request_id',
   COALESCE((SELECT request_id FROM background_job_waiters
     WHERE request_scope = json_extract(body, '$.request.scope')
       AND consumer_ref = json_extract(body, '$.request.consumer_ref')
       AND (state IN ('pending','awaiting_hydration') OR updated_at_ms > json_extract(body, '$.now_ms') - 3600000)
     ORDER BY updated_at_ms DESC, request_id DESC LIMIT 1), json_extract(body, '$.request.request_id')))
 WHEN json_extract(body, '$.request.scope') = 'library'
   AND json_extract(body, '$.library_request.kind') = 'full'
   AND json_extract(body, '$.library_request.trigger') = 'scheduled'
   AND NOT EXISTS (SELECT 1 FROM background_job_waiters
     WHERE request_scope = 'library' AND request_id = json_extract(body, '$.request.request_id'))
 THEN json_set(body, '$.request.request_id', COALESCE((
   SELECT waiter.request_id FROM background_library_requests intent
   JOIN background_job_waiters waiter ON waiter.request_scope = 'library' AND waiter.request_id = intent.request_id
   JOIN background_jobs job ON job.id = intent.job_id
   WHERE intent.library_id = json_extract(body, '$.payload.library_id')
     AND waiter.request_digest = json_extract(body, '$.request.request_digest')
     AND waiter.state = 'pending' AND job.state IN ('queued','running')
   ORDER BY waiter.created_at_ms, waiter.request_id LIMIT 1), json_extract(body, '$.request.request_id')))
 WHEN json_type(body, '$.library_offer_interval_ms') IS NOT NULL
 THEN json_set(body, '$.request.request_id', COALESCE((
   SELECT waiter.request_id FROM background_library_requests intent
   JOIN background_job_waiters waiter ON waiter.request_scope = 'library' AND waiter.request_id = intent.request_id
   LEFT JOIN background_jobs job ON job.id = intent.job_id
   WHERE intent.library_id = json_extract(body, '$.payload.library_id')
     AND waiter.request_digest = json_extract(body, '$.request.request_digest')
     AND ((waiter.state = 'pending' AND job.state IN ('queued','running'))
       OR (waiter.state IN ('succeeded','failed')
         -- Bounded both ways: a receipt dated ahead by a fast clock cannot
         -- hold every later offer until the other nodes catch up.
         AND abs(json_extract(body, '$.now_ms') - waiter.created_at_ms) < json_extract(body, '$.library_offer_interval_ms')))
   ORDER BY waiter.created_at_ms DESC, waiter.request_id LIMIT 1), json_extract(body, '$.request.request_id')))
 ELSE body END AS body FROM input
), snapshot AS MATERIALIZED (
  SELECT body,
    (SELECT job_id FROM background_job_waiters
      WHERE request_scope = json_extract(body, '$.request.scope')
        AND request_id = json_extract(body, '$.request.request_id')) AS prior_job,
    (SELECT request_digest FROM background_job_waiters
      WHERE request_scope = json_extract(body, '$.request.scope')
        AND request_id = json_extract(body, '$.request.request_id')) AS prior_digest,
    (SELECT receipt_expires_ms FROM background_job_waiters
      WHERE request_scope = json_extract(body, '$.request.scope')
        AND request_id = json_extract(body, '$.request.request_id')) AS prior_expiry,
    (SELECT state FROM background_job_waiters
      WHERE request_scope = json_extract(body, '$.request.scope')
        AND request_id = json_extract(body, '$.request.request_id')) AS prior_state,
    COALESCE(
      (SELECT id FROM background_jobs
        WHERE dedupe_key = json_extract(body, '$.dedupe_key')
          AND state IN ('queued','running','cancelling')),
      CASE WHEN json_type(body, '$.legacy_key') IS NOT NULL THEN
        (SELECT id FROM background_jobs
          WHERE dedupe_key = json_extract(body, '$.dedupe_key')
            AND id IN (
              SELECT CAST(json_extract(body, '$.id') AS TEXT)
              UNION
              SELECT mapped.job_id FROM background_job_legacy mapped
               WHERE mapped.state = 'materialized'
                 AND mapped.kind = 'fragment_index_build'
                 AND json_extract(mapped.snapshot_json, '$.cache_key')
                     = json_extract(body, '$.payload.cache_key')
            )
          ORDER BY created_at_ms DESC, id LIMIT 1)
      END) AS keyed_job,
    "#,
    text_join_job!(),
    r#" AS text_job
  FROM request
), active AS MATERIALIZED (
  SELECT *, COALESCE(text_job, keyed_job) AS active_job FROM snapshot
), job_snapshot AS MATERIALIZED (
  SELECT *,
    (SELECT state FROM background_jobs WHERE id=active_job) AS active_state,
    (SELECT payload_json FROM background_jobs WHERE id=active_job) AS active_payload
  FROM active
), classified AS MATERIALIZED (
  SELECT *, CASE
    WHEN json_extract(body,'$.payload.kind')='dv_levels_scan' AND NOT EXISTS(
      SELECT 1 FROM files f WHERE f.id=json_extract(body,'$.payload.file_id')
      AND f.size=json_extract(body,'$.payload.source_size') AND f.mtime=json_extract(body,'$.payload.source_mtime')
      AND f.probe_json IS NOT NULL AND "#,
    crate::scan::dv_levels::needs_read_sql!("f.probe_json"),
    r#"
      AND f.video_codec='hevc' AND f.dv_profile IN (5,7,8) AND f.dv_rpu_present=1) THEN 'no_demand'
    WHEN json_extract(body,'$.payload.kind')='dv_levels_scan' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind='dv_levels_scan'
        AND state IN ('queued','running','cancelling')) >= 64 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind')='hdr10plus_generation' AND NOT EXISTS(
      SELECT 1 FROM files f WHERE f.id=json_extract(body,'$.payload.file_id')
      AND f.size=json_extract(body,'$.payload.source_size') AND f.mtime=json_extract(body,'$.payload.source_mtime')
      AND f.dv_profile IN (7, 8) AND f.dv_bl_compat_id IN (1, 6) AND COALESCE(f.hdr_format, '') <> 'HDR10+'
      AND NOT EXISTS(SELECT 1 FROM hdr10plus_generated_r1 g WHERE g.file_id=f.id AND g.size=f.size
        AND g.mtime=f.mtime AND g.version=json_extract(body,'$.payload.version'))) THEN 'no_demand'
    WHEN json_extract(body,'$.payload.kind')='hdr10plus_generation' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind='hdr10plus_generation'
        AND state IN ('queued','running','cancelling')) >= 64 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind')='audio_equivalence_scan' AND NOT EXISTS(
      SELECT 1 FROM files f WHERE f.id=json_extract(body,'$.payload.file_id')
      AND f.size=json_extract(body,'$.payload.source_size') AND f.mtime=json_extract(body,'$.payload.source_mtime')
      AND f.probe_json IS NOT NULL AND "#,
    crate::scan::audio_equivalence::needs_measure_sql!("f.probe_json", "f.audio_streams"),
    r#") THEN 'no_demand'
    WHEN json_extract(body,'$.payload.kind')='audio_equivalence_scan' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind='audio_equivalence_scan'
        AND state IN ('queued','running','cancelling')) >= 64 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind')='dv_title_scan' AND NOT EXISTS(
      SELECT 1 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
      WHERE d.revision=json_extract(body,'$.payload.probe_revision') AND d.file_id=json_extract(body,'$.payload.file_id')
      AND d.scanner_digest=json_extract(body,'$.payload.scanner_digest')
      AND f.size=json_extract(body,'$.payload.source_size') AND f.mtime=json_extract(body,'$.payload.source_mtime')
      AND CASE
        WHEN json_extract(body,'$.m7_reopen')=1 THEN d.terminal=1
          AND prior_job IS NULL AND active_job IS NULL
          AND json_extract(body,'$.request.scope')='dv-title'
        WHEN json_type(body,'$.native_fel_head_reopen') IS NULL THEN d.terminal=0
        ELSE json_extract(body,'$.native_fel_head_reopen')=1 AND prior_job IS NULL
          AND ((json_extract(body,'$.request.scope')='dv-native-fel-head'
              AND json_extract(body,'$.request.consumer_kind')='native_fel_head')
            OR (json_extract(body,'$.request.scope')='dv-fel-requalification'
              AND json_extract(body,'$.request.consumer_kind')='fel_requalification'))
          AND f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json)
          AND json_extract(f.probe_json,'$.plurx_dv_title_v1.complete')=1
          AND (
            (json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract(body,'$.request.request_digest')||'.request.identity')=json_extract(body,'$.request.request_digest')
             AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract(body,'$.request.request_digest')||'.verdict.admitted')=1)
            OR (json_extract(body,'$.native_fel_head_measure_missing')=1
             AND json_type(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract(body,'$.request.request_digest')) IS NULL)
          )
          AND (
            (d.terminal=1 AND NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_title_scan'
              AND j.state IN ('queued','running','cancelling') AND json_extract(j.payload_json,'$.file_id')=+d.file_id))
            -- A viewer joins the sweep's still-queued reopen of this title,
            -- which then serves the viewer's node first (DEMAND_ROWS).
            OR (d.terminal=0 AND json_extract(body,'$.request.consumer_kind')='native_fel_head'
              AND active_job IS NOT NULL AND active_state='queued'
              AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=active_job
                AND w.consumer_kind='fel_requalification' AND w.state='pending')
              AND NOT EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=active_job
                AND w.state IN ('pending','awaiting_hydration') AND w.consumer_kind!='fel_requalification'))
          )
      END) THEN 'no_demand'
    WHEN json_type(body, '$.legacy_key') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM background_job_legacy WHERE legacy_key = json_extract(body, '$.legacy_key')
        AND state = 'awaiting_import'
    ) THEN 'legacy_settled'
    WHEN json_type(body, '$.legacy_key') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM files WHERE id = json_extract(body, '$.payload.file_id')
        AND size = json_extract(body, '$.payload.source_size') AND mtime = json_extract(body, '$.payload.source_mtime')
    ) THEN 'source_changed'
    WHEN json_type(body, '$.producer_lease') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM job_leases WHERE resource = json_extract(body, '$.producer_lease.resource')
      AND owner_node_id = json_extract(body, '$.producer_lease.owner_node_id')
      AND fence = json_extract(body, '$.producer_lease.fence')
      AND revision = json_extract(body, '$.producer_lease.revision')
      AND expires_at_ms = json_extract(body, '$.producer_lease.expires_at_unix_ms')
      AND expires_at_ms > json_extract(body, '$.now_ms')
      AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || owner_node_id)
    ) THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_translation_prepare','subtitle_translation_range')
      AND NOT ("#,
    translation_admission!(
        "json_extract(body,'$.payload')",
        "json_extract(body,'$.now_ms')",
        "json_extract(body,'$.id')"
    ),
    r#") THEN 'no_demand'
    WHEN json_extract(body, '$.payload.kind') = 'subtitle_extract' AND (
      json_type(body, '$.subtitle_request') IS NULL OR NOT EXISTS (
        SELECT 1 FROM analysis_requests request JOIN files file ON file.id = request.file_id
          AND file.size = request.source_size AND file.mtime = request.source_mtime
        WHERE request.request_id = json_extract(body, '$.subtitle_request.request_id')
          AND request.request_id = json_extract(body, '$.payload.source_generation')
          AND request.file_id = json_extract(body, '$.payload.file_id')
          AND request.pipeline_version = json_extract(body, '$.subtitle_request.pipeline_version')
          AND request.component = 'subtitle_source' AND request.cancel_requested = 0
          AND request.state IN ('queued','running')
          AND request.video_identity = '' AND request.target_node_id = ''
      )) THEN 'request_fenced'
    WHEN json_type(body,'$.repair_id') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM background_artifact_repairs repair WHERE repair.id = json_extract(body,'$.repair_id')
        AND repair.phase = json_extract(body,'$.repair_phase') AND repair.expires_ms > json_extract(body,'$.now_ms')
        AND json_extract(body,'$.request.scope') = 'artifact-repair'
        AND json_extract(body,'$.request.request_id') = repair.id || ':' || repair.phase
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || repair.target_node_id)
        AND ((repair.phase IN ('copy','deliver') AND json_extract(body,'$.payload.kind') = 'artifact_hydrate'
          AND json_extract(body,'$.payload.artifact_key') = repair.artifact_key
          AND json_extract(body,'$.payload.target_node_id') = repair.target_node_id)
          OR (repair.phase = 'build' AND json_extract(body,'$.payload') = repair.producer_payload
            AND (json_extract(body,'$.payload.kind') = 'artwork_derivative'
              OR (json_extract(body,'$.payload.kind') = 'transcode_prepare' AND EXISTS (SELECT 1 FROM files
                WHERE id = json_extract(body,'$.payload.file_id') AND size = json_extract(body,'$.payload.source_size')
                  AND mtime = json_extract(body,'$.payload.source_mtime'))))))) THEN 'no_demand'
    WHEN json_type(body,'$.repair_id') IS NOT NULL AND prior_job IS NULL AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_job_waiters WHERE request_scope = 'artifact-repair'
        AND state IN ('pending','awaiting_hydration')) >= 64 THEN 'queue_full'
    -- An existing receipt cannot authorize a consumed/stale analysis claim or
    -- a source generation that no longer exists. Fence both atomically before
    -- receipt reuse can report success or raise job/waiter priority.
    WHEN json_type(body, '$.analysis_request') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM analysis_requests WHERE request_id = json_extract(body, '$.analysis_request.request_id')
        AND state = 'running' AND component = 'fragment_index' AND cancel_requested = 0
        AND owner_node_id = json_extract(body, '$.analysis_request.owner_node_id')
        AND fence = json_extract(body, '$.analysis_request.fence') AND lease_expires_ms > json_extract(body, '$.now_ms')
        AND file_id = json_extract(body, '$.fragment_domain.file_id')
        AND source_size = json_extract(body, '$.fragment_domain.source_size')
        AND source_mtime = json_extract(body, '$.fragment_domain.source_mtime')
        AND target_node_id = json_extract(body, '$.fragment_domain.target_node_id')
        AND force_rebuild = json_extract(body, '$.analysis_request.force_rebuild')
        AND requested_generation = json_extract(body, '$.analysis_request.requested_generation')
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || owner_node_id)
    ) THEN 'request_fenced'
    WHEN json_type(body, '$.fragment_domain') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM files WHERE id = json_extract(body, '$.fragment_domain.file_id')
        AND size = json_extract(body, '$.fragment_domain.source_size') AND mtime = json_extract(body, '$.fragment_domain.source_mtime')
    ) THEN 'source_changed'
    WHEN prior_job IS NOT NULL AND prior_digest != json_extract(body, '$.request.request_digest') THEN 'conflict'
    WHEN prior_job IS NOT NULL THEN 'existing'
    WHEN json_extract(body,'$.payload.kind') = 'media_probe' AND NOT EXISTS (SELECT 1 FROM job_leases lease
 WHERE lease.resource = json_extract(json_extract(body,'$.payload'),'$.coordinator.resource')
 AND lease.owner_node_id = json_extract(json_extract(body,'$.payload'),'$.coordinator.node_id')
 AND lease.fence = json_extract(json_extract(body,'$.payload'),'$.coordinator.fence')
 AND lease.expires_at_ms > json_extract(body,'$.now_ms')
 AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || lease.owner_node_id)
 AND NOT EXISTS (SELECT 1 FROM background_job_domain_leases binding WHERE binding.resource = lease.resource
   AND (binding.domain_fence != lease.fence OR NOT EXISTS (SELECT 1 FROM background_jobs parent
    WHERE parent.id = binding.job_id AND parent.fence = binding.job_fence AND parent.state = 'running'
     AND parent.owner_node_id = binding.node_id AND parent.owner_boot_id = binding.boot_id AND parent.claim_id = binding.claim_id
     AND parent.lease_expires_ms > json_extract(body,'$.now_ms'))))) THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind') = 'media_probe' AND NOT EXISTS (SELECT 1 FROM files file JOIN items item ON item.id = file.item_id
 WHERE file.id = json_extract(json_extract(body,'$.payload'),'$.file_id')
 AND file.size = json_extract(json_extract(body,'$.payload'),'$.source_size') AND file.mtime = json_extract(json_extract(body,'$.payload'),'$.source_mtime')
 AND (json_extract(json_extract(body,'$.payload'),'$.coordinator.resource') = 'repair:probe'
   OR json_extract(json_extract(body,'$.payload'),'$.coordinator.resource') = 'scan:library:' || item.library_id)) THEN 'source_changed'
    WHEN json_extract(body,'$.payload.kind') = 'media_probe' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind = 'media_probe' AND state IN ('queued','running','cancelling')
        AND json_extract(payload_json,'$.coordinator') = json_extract(body,'$.payload.coordinator')) >= 128 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_text_translate','subtitle_text_translate_artifact','subtitle_text_model_operation') AND NOT ("#,
    text_admission!(
        "json_extract(body,'$.payload')",
        "json_extract(body,'$.now_ms')"
    ),
    r#") THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_text_translate','subtitle_text_translate_artifact')
      AND (json_extract(body,'$.request.scope') IS NOT 'subtitle-text-user:' || json_extract(body,'$.payload.admin_user_id')
        OR json_extract(body,'$.request.consumer_kind') IS NOT 'subtitle_text_translation') THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_text_translate','subtitle_text_translate_artifact')
      AND EXISTS(SELECT 1 FROM users ai_viewer WHERE ai_viewer.id=json_extract(body,'$.payload.admin_user_id') AND ai_viewer.is_admin=0)
      AND "#,
    super::ai_subtitles::active_ai_work!(
        "json_extract(body,'$.payload.admin_user_id')",
        "json_extract(body,'$.now_ms')",
        "NULL",
        "active_job"
    ),
    r#">=2 THEN 'user_quota'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_text_translate','subtitle_text_translate_artifact') AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind IN ('subtitle_text_translate','subtitle_text_translate_artifact') AND state IN ('queued','running','cancelling'))>=32 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind') = 'subtitle_text_model_operation' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind='subtitle_text_model_operation' AND state IN ('queued','running','cancelling'))>=32 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind')='subtitle_transcribe_managed' AND NOT ("#,
    subtitle_managed_admission!(),
    r#") THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind')='subtitle_transcribe' AND NOT ("#,
    subtitle_advanced_admission!(),
    r#") THEN 'producer_fenced'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_transcribe','subtitle_transcribe_managed') AND NOT EXISTS (
      SELECT 1 FROM files WHERE id = json_extract(body,'$.payload.file_id')
        AND size = json_extract(body,'$.payload.source_size') AND mtime = json_extract(body,'$.payload.source_mtime')
        AND probe_json IS NOT NULL) THEN 'source_changed'
    WHEN json_extract(body,'$.payload.kind') IN ('subtitle_transcribe','subtitle_transcribe_managed') AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind IN ('subtitle_transcribe','subtitle_transcribe_managed')
        AND state IN ('queued','running','cancelling')) >= 32 THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind') = 'subtitle_model_operation' AND active_job IS NULL
      AND ((SELECT COUNT(*) FROM background_jobs WHERE kind='subtitle_model_operation'
          AND state IN ('queued','running','cancelling')) >= 64
        OR (SELECT COUNT(*) FROM background_jobs WHERE kind='subtitle_model_operation'
          AND target_node_id=json_extract(body,'$.payload.target_node_id')
          AND state IN ('queued','running','cancelling')) >= 8) THEN 'queue_full'
    WHEN json_extract(body,'$.payload.kind') = 'semantic_embedding' AND NOT EXISTS (
      SELECT 1 FROM items WHERE id = json_extract(body,'$.payload.item_id')) THEN 'source_changed'
    WHEN json_extract(body,'$.payload.kind') = 'semantic_embedding' AND EXISTS (
      SELECT 1 FROM background_embeddings WHERE item_id = json_extract(body,'$.payload.item_id')
        AND content_digest = json_extract(body,'$.payload.content_digest')
        AND model_digest = json_extract(body,'$.payload.model_digest')) THEN 'no_demand'
    WHEN json_extract(body,'$.payload.kind') = 'semantic_embedding' AND active_job IS NULL
      AND (SELECT COUNT(*) FROM background_jobs WHERE kind = 'semantic_embedding'
        AND state IN ('queued','running','cancelling')) >= 64 THEN 'queue_full'
    WHEN json_type(body, '$.library_request') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM libraries WHERE id = json_extract(body, '$.payload.library_id')) THEN 'source_changed'
    WHEN json_type(body, '$.library_request') IS NOT NULL AND (SELECT COUNT(*) FROM background_library_requests request
      JOIN background_job_waiters waiter ON waiter.request_scope = 'library' AND waiter.request_id = request.request_id
      WHERE request.library_id = json_extract(body, '$.payload.library_id') AND waiter.state = 'pending') >= 256 THEN 'queue_full'
    WHEN json_type(body, '$.offline_join') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM offline_packages package JOIN background_jobs original
        ON original.id = json_extract(body, '$.offline_join.job_id')
      JOIN files file ON file.id = package.file_id AND file.size = package.source_size AND file.mtime = package.source_mtime
      WHERE package.id = json_extract(body, '$.offline_join.package_id') AND package.state = 'preparing'
        AND package.node_id = json_extract(body, '$.offline_join.node_id')
        AND package.claim_generation = json_extract(body, '$.offline_join.claim_generation')
        AND package.recipe_hash = json_extract(body, '$.offline_join.recipe_hash')
        AND package.decoder_recovery_state = 'primary' AND package.expires_at > json_extract(body, '$.now_ms') / 1000
        AND original.state = 'running' AND original.owner_node_id = package.node_id
        AND original.id = active_job AND original.lease_expires_ms > json_extract(body, '$.now_ms')
        AND json_extract(original.checkpoint_json, '$.recipe_node_id') = package.node_id
        AND json_extract(original.checkpoint_json, '$.effective_recipe_hash') = package.recipe_hash
        AND json_extract(original.payload_json, '$.file_id') = package.file_id
        AND json_extract(original.payload_json, '$.source_size') = package.source_size
        AND json_extract(original.payload_json, '$.source_mtime') = package.source_mtime
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || original.owner_node_id)
    ) THEN 'no_demand'
    WHEN json_type(body, '$.cache_repair_of') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM background_jobs original WHERE original.id = json_extract(body, '$.cache_repair_of')
        AND original.kind = 'transcode_prepare' AND original.state = 'succeeded' AND original.payload_version = 1
        AND original.dedupe_key = json_extract(body, '$.dedupe_key')
        AND original.id = ("#,
    latest_job_for_dedupe!("original.dedupe_key"),
    r#")
        AND json_valid(original.result_ref) AND NOT EXISTS (
            SELECT 1 FROM transcode_cache_locations location
            WHERE location.recipe_hash = CASE WHEN json_valid(original.result_ref) THEN json_extract(original.result_ref, '$.recipe_hash') END
                AND location.complete = 1)
    ) THEN 'no_demand'
    WHEN json_type(body, '$.cache_repair_of') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM files WHERE id = json_extract(body, '$.payload.file_id')
        AND size = json_extract(body, '$.payload.source_size') AND mtime = json_extract(body, '$.payload.source_mtime')
    ) THEN 'source_changed'
    WHEN json_type(body, '$.retry_of') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM background_jobs original WHERE original.id = json_extract(body, '$.retry_of')
        AND original.state IN ('failed','cancelled') AND original.payload_version = 1
        AND original.kind IN ('transcode_prepare','artifact_hydrate','dv_refit')
        AND original.dedupe_key = json_extract(body, '$.dedupe_key')
    ) THEN 'conflict'
    WHEN json_type(body, '$.retry_of') IS NOT NULL
      AND json_extract(body, '$.payload.kind') IN ('transcode_prepare','dv_refit') AND NOT EXISTS (
        SELECT 1 FROM files WHERE id = json_extract(body, '$.payload.file_id')
          AND size = json_extract(body, '$.payload.source_size')
          AND mtime = json_extract(body, '$.payload.source_mtime')
    ) THEN 'source_changed'
    WHEN json_type(body, '$.retry_of') IS NOT NULL
      AND json_extract(body, '$.payload.kind') = 'artifact_hydrate' AND NOT EXISTS (
        SELECT 1 FROM cluster_fragment_index_artifacts artifact JOIN files file ON file.id = artifact.file_id
          AND file.size = artifact.source_size AND file.mtime = artifact.source_mtime
        WHERE artifact.cache_key = CAST(substr(CAST(json_extract(body, '$.payload.artifact_key') AS BLOB),
          length(CAST('fragment:' AS BLOB)) + 1) AS TEXT)
          AND 'fragment:' || artifact.cache_key = json_extract(body, '$.payload.artifact_key')
      UNION ALL SELECT 1 FROM background_artwork_locations artifact
        WHERE artifact.artifact_key = CAST(substr(CAST(json_extract(body, '$.payload.artifact_key') AS BLOB),
          length(CAST('artwork:' AS BLOB)) + 1) AS TEXT)
          AND 'artwork:' || artifact.artifact_key = json_extract(body, '$.payload.artifact_key')
      UNION ALL SELECT 1 FROM background_transcode_artifacts artifact JOIN files file ON file.id = artifact.file_id
          AND file.size = artifact.source_size AND file.mtime = artifact.source_mtime
        WHERE 'transcode:' || artifact.recipe_hash || ':' || artifact.manifest_digest = json_extract(body, '$.payload.artifact_key')
    ) THEN 'source_changed'
    WHEN json_type(body, '$.delivery_parent') IS NOT NULL AND NOT EXISTS (
      SELECT 1 FROM background_job_waiters WHERE job_id = json_extract(body, '$.delivery_parent')
        AND target_node_id = json_extract(body, '$.payload.target_node_id') AND state = 'awaiting_hydration'
        AND (deadline_ms IS NULL OR deadline_ms > json_extract(body, '$.now_ms'))
        AND CASE WHEN json_valid(result_ref) THEN COALESCE(CASE json_extract(result_ref, '$.artifact_kind') WHEN 'fragment_index' THEN 'fragment:' WHEN 'artwork' THEN 'artwork:' END || json_extract(result_ref, '$.artifact_key'), 'transcode:' || json_extract(result_ref,'$.recipe_hash') || ':' || json_extract(result_ref,'$.manifest_digest')) END = json_extract(body, '$.payload.artifact_key')
    ) THEN 'no_demand'
    WHEN json_extract(body, '$.fragment_repair') = 1 AND NOT EXISTS (
      SELECT 1 FROM cluster_fragment_index_artifacts WHERE cache_key = json_extract(body, '$.fragment_domain.cache_key')
        AND file_id = json_extract(body, '$.fragment_domain.file_id')
        AND source_size = json_extract(body, '$.fragment_domain.source_size')
        AND source_mtime = json_extract(body, '$.fragment_domain.source_mtime')
        AND source_sha256 = json_extract(body, '$.fragment_domain.source_sha256')
        AND pipeline_sha256 = json_extract(body, '$.fragment_domain.pipeline_sha256')
    ) THEN 'conflict'
    WHEN json_type(body, '$.fragment_domain') IS NOT NULL
      AND COALESCE(json_extract(body, '$.analysis_request.force_rebuild'), 0) = 0
      AND json_extract(body, '$.fragment_domain.cache_key') != COALESCE((
        SELECT generation_cache_key FROM cluster_fragment_index_heads WHERE logical_cache_key = json_extract(body, '$.logical_key')
      ), json_extract(body, '$.logical_key')) THEN 'conflict'
    WHEN json_type(body, '$.fragment_domain') IS NOT NULL
      AND COALESCE(json_extract(body, '$.analysis_request.force_rebuild'), 0) = 0
      AND EXISTS (SELECT 1 FROM cluster_fragment_index_jobs
        WHERE cache_key = json_extract(body, '$.fragment_domain.cache_key')
          AND target_node_id = json_extract(body, '$.fragment_domain.target_node_id')
          AND state IN ('failed','cancelled')
          AND (COALESCE(last_error_code, '') != 'queue_expired' OR index_retry_deadline_ms != 0)
          -- A repair nobody cancelled only ran out of time in the queue, and
          -- the copy that needs it still waits: its next window may ask
          -- again. A cancelled one keeps its receipt, ended before its
          -- deadline.
          AND NOT (state = 'cancelled' AND json_extract(body, '$.fragment_repair') = 1
            AND NOT EXISTS (SELECT 1 FROM background_job_waiters ended
              WHERE ended.request_scope = json_extract(body, '$.request.scope')
                AND ended.request_id > json_extract(body, '$.fragment_domain.cache_key') || ':'
                AND ended.request_id < json_extract(body, '$.fragment_domain.cache_key') || ';'
                AND ended.state = 'cancelled' AND ended.updated_at_ms < ended.deadline_ms))) THEN 'domain_terminal'
    WHEN active_state = 'cancelling' THEN 'job_cancelling'
    -- A draining group takes no new work. Joining live work is not new work,
    -- nor is what continues work already accepted: a legacy import, a
    -- delivery of a finished job, the job of an analysis or subtitle request
    -- already queued, an offline package joining its running job, the next
    -- phase of an accepted artifact repair, the repair build of a published
    -- fragment index no holder can serve, a follow-on step a running job
    -- enqueues to finish (`enqueue_continuation`), and a title scan a waiting
    -- viewer starts (`viewer_waited`; its playback waiter commits with it).
    WHEN active_job IS NULL AND json_type(body, '$.legacy_key') IS NULL
      AND json_type(body, '$.delivery_parent') IS NULL AND json_type(body, '$.analysis_request') IS NULL
      AND json_type(body, '$.subtitle_request') IS NULL AND json_type(body, '$.offline_join') IS NULL
      AND json_type(body, '$.repair_id') IS NULL AND COALESCE(json_extract(body, '$.fragment_repair'), 0) = 0
      AND json_type(body, '$.continuation_of') IS NULL
      AND json_type(body, '$.viewer_waited') IS NULL
      AND "#,
    crate::store::background_jobs_observation::job_draining_sql!(
        "body",
        "json_extract(body, '$.payload.kind')"
    ),
    r#" THEN 'group_draining'
    WHEN active_job IS NOT NULL AND text_job IS NULL AND json_remove(active_payload, '$.reason', '$.spec.source_name', '$.candidate_catalog') != json_remove(json_extract(body, '$.payload'), '$.reason', '$.spec.source_name', '$.candidate_catalog') THEN 'conflict'
    WHEN json_type(body, '$.legacy_key') IS NULL AND EXISTS (SELECT 1 FROM background_jobs WHERE id = json_extract(body, '$.id')) THEN 'conflict'
    WHEN json_type(body, '$.legacy_key') IS NULL AND json_extract(body, '$.priority') < 2
      AND EXISTS (SELECT 1 FROM background_job_legacy WHERE state = 'awaiting_import') THEN 'queue_full'
    WHEN json_extract(body, '$.request.scope') IN ('automatic:transcode','automatic:transcode-repair','automatic:hot-copy')
      AND (SELECT COUNT(*) FROM background_job_waiters WHERE request_scope IN ('automatic:transcode','automatic:transcode-repair','automatic:hot-copy')
        AND state IN ('pending','awaiting_hydration') AND (deadline_ms IS NULL OR deadline_ms > json_extract(body, '$.now_ms')))
        + (SELECT COUNT(*) FROM background_predictions WHERE state = 'pending' AND expires_ms > json_extract(body,'$.now_ms')) >= 64 THEN 'queue_full'
    WHEN (SELECT COUNT(*) FROM background_job_waiters) >= 16384 THEN 'queue_full'
    WHEN json_extract(body, '$.request.scope') LIKE 'user:%' AND (SELECT COUNT(*) FROM background_job_waiters
      WHERE request_scope = json_extract(body, '$.request.scope')
        AND state IN ('pending','awaiting_hydration')) >= 128 THEN 'queue_full'
    WHEN active_job IS NULL AND (SELECT COUNT(*) FROM background_jobs) >= 10000
      AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.state IN ('succeeded','failed','cancelled')
        AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
          AND remaining.kind = 'fragment_index_build'
          AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
        AND NOT EXISTS (SELECT 1 FROM background_job_waiters
          WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
) THEN 'queue_full'
    WHEN active_job IS NULL AND (SELECT COUNT(*) FROM background_jobs
      WHERE state IN ('queued','running','cancelling')) >=
        CASE WHEN json_extract(body, '$.priority') >= 2 THEN 4096 ELSE 3840 END THEN 'queue_full'
    WHEN active_job IS NULL AND (SELECT COUNT(*) FROM background_job_attempts) +
      (SELECT COUNT(*) FROM background_jobs WHERE state IN ('queued','running','cancelling')) >= 40000 THEN 'queue_full'
    ELSE 'accepted' END AS outcome
  FROM job_snapshot
)
INSERT INTO background_job_lifecycle_commands (id, operation, request_json, result_json)
SELECT json_extract(body, '$.id'), 'enqueue', body,
  CASE outcome
    WHEN 'accepted' THEN json_object('outcome', outcome,
      'job_id', COALESCE(active_job, json_extract(body, '$.id')),
      'receipt_expires_ms', json_extract(body, '$.now_ms') + 604800000)
    WHEN 'existing' THEN json_object('outcome', outcome, 'job_id', prior_job,
      'receipt_expires_ms', prior_expiry, 'cancelled', json(CASE WHEN prior_state = 'cancelled' THEN 'true' ELSE 'false' END))
    WHEN 'job_cancelling' THEN json_object('outcome', outcome, 'retry_after_ms', 1000)
    ELSE json_object('outcome', outcome) END
FROM classified
RETURNING result_json
"#
);

pub(super) const JOB_JSON: &str = r#"json_object(
    'id', id, 'payload_version', payload_version, 'payload', json(payload_json),
    'dedupe_key', dedupe_key, 'priority', priority, 'state', state,
    'token', CASE WHEN owner_node_id IS NOT NULL THEN json_object(
      'job_id', id, 'node_id', owner_node_id, 'boot_id', owner_boot_id,
      'claim_id', claim_id, 'fence', fence, 'revision', revision,
      'lease_expires_ms', lease_expires_ms) ELSE NULL END,
    'fence', fence, 'revision', revision, 'failed_attempts', failed_attempts,
    'attempt_limit', attempt_limit, 'retry_deadline_ms', retry_deadline_ms,
    'attempt_errors', attempt_errors, 'index_diagnostic_json', index_diagnostic_json,
    'yield_count', yield_count, 'abandoned_count', abandoned_count,
    'not_before_ms', not_before_ms, 'checkpoint', json(checkpoint_json),
    'result_ref', result_ref, 'last_error_code', last_error_code,
    'created_at_ms', created_at_ms, 'updated_at_ms', updated_at_ms
)"#;

// The claim statement's WHERE clause, one fragment per predicate group
// (docs/cluster/CLAIM-LOCAL-VERDICT-BUILD.md §3.1). `CLAIM_SQL` is the
// authority and is assembled from these fragments verbatim; the local claim
// verdict and the candidate listing are assembled from the same fragments, so
// neither can drift from what the statement admits. Every fragment reads the
// claimed row as the unaliased `background_jobs` and the request as `$1`
// (`node_id`, `now_ms` and, in the identity and ledger groups, the claim's own
// fields). The source fragments take the job id expression as `$job`: the
// statement and the verdict bind it to the request's `job_id`, which SQLite
// pushes into every branch of the resource view; a listing binds the row.

/// The CAS identity: the job, the revision the claimant saw, kind and payload.
macro_rules! claim_identity {
    () => {
        r#"id = json_extract($1, '$.job_id')
  AND revision = json_extract($1, '$.expected_revision')
  AND kind = json_extract($1, '$.kind') AND payload_version = json_extract($1, '$.payload_version')"#
    };
}

/// A subtitle extraction is claimable only while its analysis request is
/// live. Every candidate listing applies this one predicate, filtered or
/// not, as the listing did before the claim statement was split: a settled
/// request's job is not work on any backend.
macro_rules! claim_subtitle_extract_demand {
    () => {
        r#"(kind != 'subtitle_extract' OR EXISTS (SELECT 1 FROM analysis_requests request JOIN files file ON file.id = request.file_id
        AND file.size = request.source_size AND file.mtime = request.source_mtime
      WHERE request.request_id = json_extract(background_jobs.payload_json, '$.source_generation')
        AND request.file_id = json_extract(background_jobs.payload_json, '$.file_id')
        AND request.component = 'subtitle_source' AND request.state IN ('queued','running')
        AND request.cancel_requested = 0))"#
    };
}

/// Per-kind demand and configuration admission.
macro_rules! claim_kind_demand {
    () => {
        concat!(
        r#"(kind!='dv_title_scan' OR EXISTS(SELECT 1 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
    WHERE d.revision=json_extract(background_jobs.payload_json,'$.probe_revision')
    AND d.file_id=json_extract(background_jobs.payload_json,'$.file_id') AND d.terminal=0
    AND d.scanner_digest=json_extract(background_jobs.payload_json,'$.scanner_digest')
    AND f.size=json_extract(background_jobs.payload_json,'$.source_size') AND f.mtime=json_extract(background_jobs.payload_json,'$.source_mtime')))
  AND (kind!='dv_title_scan' OR NOT EXISTS (
      SELECT 1 FROM background_job_waiters w
      WHERE w.job_id=background_jobs.id AND w.consumer_kind IN ('native_fel_head','fel_requalification')
    ) OR EXISTS (
      SELECT 1 FROM background_job_waiters w WHERE w.job_id=background_jobs.id
        AND w.state IN ('pending','awaiting_hydration')
        AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract($1,'$.now_ms'))
        AND (w.consumer_kind IN ('playback_qualification','dv_title_scan')
          OR (w.consumer_kind='native_fel_head' AND w.target_node_id=json_extract($1,'$.node_id'))
          -- A joined viewer is served first: the sweep's node waits for it.
          OR (w.consumer_kind='fel_requalification' AND w.target_node_id=json_extract($1,'$.node_id')
            AND NOT EXISTS (SELECT 1 FROM background_job_waiters v WHERE v.job_id=background_jobs.id
              AND v.consumer_kind='native_fel_head' AND v.state IN ('pending','awaiting_hydration')
              AND v.deadline_ms>json_extract($1,'$.now_ms'))))
    ))
  AND (kind!='subtitle_text_model_operation' OR ("#,
    text_admission!("payload_json", "json_extract($1,'$.now_ms')"),
    r#"))
  AND (kind NOT IN ('subtitle_text_translate','subtitle_text_translate_artifact') OR ("#,
    text_worker_admission!("background_jobs.payload_json", "json_extract($1,'$.now_ms')", "background_jobs.id"),
    r#"))
  AND (kind NOT IN ('subtitle_translation_prepare','subtitle_translation_range') OR ("#,
    translation_admission!(
        "background_jobs.payload_json",
        "json_extract($1,'$.now_ms')",
        "background_jobs.id"
    ),
    r#"))
  AND (kind!='subtitle_transcribe_managed' OR ("#,
    subtitle_managed_admission!(),
    r#"))
  AND (kind!='subtitle_transcribe' OR ("#,
    subtitle_advanced_admission!(),
    r#"))
  AND (kind!='subtitle_transcribe_managed' OR EXISTS (SELECT 1 FROM files file WHERE file.id=json_extract(background_jobs.payload_json,'$.file_id') AND file.size=json_extract(background_jobs.payload_json,'$.source_size') AND file.mtime=json_extract(background_jobs.payload_json,'$.source_mtime') AND file.probe_json IS NOT NULL))
  -- Match the subtitle projection's preconditions before its trigger runs. A
  -- settled request is an ordinary lost claim, never an ambiguous SQL failure.
  AND "#,
    claim_subtitle_extract_demand!(),
    r#"
  AND (kind != 'media_probe' OR (EXISTS (SELECT 1 FROM job_leases lease
 WHERE lease.resource = json_extract(background_jobs.payload_json,'$.coordinator.resource')
 AND lease.owner_node_id = json_extract(background_jobs.payload_json,'$.coordinator.node_id')
 AND lease.fence = json_extract(background_jobs.payload_json,'$.coordinator.fence')
 AND lease.expires_at_ms > json_extract($1,'$.now_ms')
 AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || lease.owner_node_id)
 AND NOT EXISTS (SELECT 1 FROM background_job_domain_leases binding WHERE binding.resource = lease.resource
   AND (binding.domain_fence != lease.fence OR NOT EXISTS (SELECT 1 FROM background_jobs parent
    WHERE parent.id = binding.job_id AND parent.fence = binding.job_fence AND parent.state = 'running'
     AND parent.owner_node_id = binding.node_id AND parent.owner_boot_id = binding.boot_id AND parent.claim_id = binding.claim_id
     AND parent.lease_expires_ms > json_extract($1,'$.now_ms')))))
  AND EXISTS (SELECT 1 FROM files file JOIN items item ON item.id = file.item_id
 WHERE file.id = json_extract(background_jobs.payload_json,'$.file_id')
 AND file.size = json_extract(background_jobs.payload_json,'$.source_size') AND file.mtime = json_extract(background_jobs.payload_json,'$.source_mtime')
 AND (json_extract(background_jobs.payload_json,'$.coordinator.resource') = 'repair:probe'
   OR json_extract(background_jobs.payload_json,'$.coordinator.resource') = 'scan:library:' || item.library_id))))
  AND (kind != 'subtitle_model_operation' OR NOT EXISTS (
    SELECT 1 FROM background_jobs other WHERE other.kind='subtitle_model_operation'
      AND other.id != background_jobs.id AND other.target_node_id=background_jobs.target_node_id
      AND other.state IN ('running','cancelling') AND other.lease_expires_ms > json_extract($1,'$.now_ms')))"#
    )
    };
}

/// The job-level attempt budget. A running row is an expired lease here (the
/// claim admits no other running row), and taking it over charges that
/// attempt, so it needs room for one more. `fragment_index_build` budgets per
/// waiter instead (see `claim_state`).
macro_rules! claim_attempt_budget {
    () => {
        r#"(kind = 'fragment_index_build' OR failed_attempts + CASE WHEN state = 'running' THEN 1 ELSE 0 END < attempt_limit)"#
    };
}

/// `attempt_errors` with the expired attempt's `lease_expired` appended,
/// compacted to the 2048-character bound. The claim takeover and the
/// expired-lease sweep charge the same entry from this one expression.
macro_rules! lease_expired_attempt_errors {
    () => {
        r#"CASE WHEN length(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || 'lease_expired') <= 2048 THEN attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || 'lease_expired' ELSE 'history_compacted,' || substr(substr(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || 'lease_expired', -1800), instr(substr(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || 'lease_expired', -1800), ',') + 1) END"#
    };
}

/// Placement, the group pause (`job_paused_sql`), queue state, retry and
/// attempt budget, a pending waiter, owner membership and the counters.
macro_rules! claim_state {
    () => {
        concat!(
            r#"(target_node_id IS NULL OR target_node_id = json_extract($1, '$.node_id'))
  AND NOT "#,
            job_paused_sql!("background_jobs", "background_jobs.kind"),
            r#"
  AND (state = 'queued' OR (state = 'running' AND lease_expires_ms <= json_extract($1, '$.now_ms')))
  AND (retry_deadline_ms = 0 OR retry_deadline_ms > json_extract($1, '$.now_ms'))
  AND "#,
            claim_attempt_budget!(),
            r#"
  AND not_before_ms <= json_extract($1, '$.now_ms')
  AND EXISTS (SELECT 1 FROM background_job_waiters WHERE job_id = background_jobs.id
    AND state = 'pending' AND (deadline_ms IS NULL OR deadline_ms > json_extract($1, '$.now_ms'))
    AND (background_jobs.kind != 'fragment_index_build' OR (
      not_before_ms <= json_extract($1, '$.now_ms')
      AND (retry_deadline_ms = 0 OR retry_deadline_ms > json_extract($1, '$.now_ms'))
      AND failed_attempts + CASE WHEN background_jobs.state = 'running'
        AND participation_fence = background_jobs.fence THEN 1 ELSE 0 END < attempt_limit)))
  AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id'))
  AND fence < 9223372036854775807 AND revision < 9223372036854775807"#
        )
    };
}

/// This claim id has no attempt yet, and the attempt ledger has room.
macro_rules! claim_attempt_ledger {
    () => {
        r#"NOT EXISTS (SELECT 1 FROM background_job_attempts WHERE claim_id = json_extract($1, '$.claim_id'))
  AND (SELECT COUNT(*) FROM background_job_attempts) < 40000"#
    };
}

/// The foreground permission group for a claim or candidate listing.
macro_rules! claim_foreground_admission {
    ($job:literal) => { concat!(
        "NOT EXISTS (SELECT 1 FROM background_job_required_resources required WHERE required.job_id=", $job,
        " AND required.resource_key LIKE 'source_io%' AND ",
        claim_foreground_window!("required.resource_key", "json_extract($1,'$.now_ms')"), ")") };
}

/// `builder` is another index build of the very bytes `background_jobs` is to
/// index, running under a live lease. The file terms are spelled as
/// `background_jobs_file_source` indexes them.
macro_rules! builds_same_file {
    () => {
        r#"background_jobs.kind='fragment_index_build' AND builder.kind='fragment_index_build'
    AND json_extract(builder.payload_json, '$.file_id')=json_extract(background_jobs.payload_json, '$.file_id')
    AND json_extract(builder.payload_json, '$.source_size')=json_extract(background_jobs.payload_json, '$.source_size')
    AND json_extract(builder.payload_json, '$.source_mtime')=json_extract(background_jobs.payload_json, '$.source_mtime')
    AND json_extract(builder.payload_json, '$.source_sha256')=json_extract(background_jobs.payload_json, '$.source_sha256')
    AND builder.id!=background_jobs.id AND builder.state IN ('running','cancelling')
    AND builder.lease_expires_ms>json_extract($1,'$.now_ms')"#
    };
}

/// `builder` belongs to the claiming process. A listing names no boot, so it
/// owns none.
macro_rules! builder_is_claimants {
    () => {
        "builder.owner_node_id IS json_extract($1,'$.node_id') AND builder.owner_boot_id IS json_extract($1,'$.boot_id')"
    };
}

/// One process reads a file for all its index builds: while one runs, the
/// file's other builds stay queued for that pass to build from its one read
/// (shared-read §5.5) instead of starting another whole-file read elsewhere.
/// The process running it may claim them, which it does to publish what the
/// pass built. The hold is the running build's own lease, so it ends with it.
/// A build a viewer waits for is never held.
macro_rules! claim_file_admission {
    ($job:literal) => { concat!(
        "(background_jobs.kind!='fragment_index_build' OR NOT EXISTS (SELECT 1 FROM background_jobs builder WHERE ",
        builds_same_file!(), " AND NOT (", builder_is_claimants!(), ")) OR ",
        live_job_interest!($job, "0", "json_extract($1,'$.now_ms')", current), ")") };
}

/// Lease `held` is this process's finished read of the same file: the claimed
/// build is published from that read and adds no reader of its own.
macro_rules! held_by_claimants_read {
    () => { concat!(
        "(held.owner_kind='job' AND EXISTS (SELECT 1 FROM background_jobs builder WHERE builder.id=held.work_id AND ",
        builds_same_file!(), " AND ", builder_is_claimants!(), "))") };
}

/// Per-root and explicit-domain holder caps, plus the unchanged provider
/// slots. A claimant excludes its own job's prior fences; other jobs
/// still count those leases through expiry plus grace, so a reader that may
/// still be running stays charged while its successor starts (a05011f26).
/// A job a viewer waits for also excludes seek-bar picture reads and the
/// subtitle promotion hash (`SUBTITLE_PROMOTION_SLOT`): they leave at their next
/// look once such a job waits, and counted here they would hold the one slot
/// kept for it. Other claims count them.
macro_rules! claim_holder_admission {
    ($job:literal) => { concat!(
        "NOT EXISTS (SELECT 1 FROM background_job_required_resources required WHERE required.job_id=", $job,
        " AND required.resource_key LIKE 'source_io%' AND ",
        claim_source_holders!("required.resource_key", "json_extract($1,'$.node_id')", "json_extract($1,'$.now_ms')",
            concat!(" AND NOT (held.owner_kind='job' AND held.work_id=", $job, ") AND NOT ", held_by_claimants_read!(), " AND NOT (held.owner_kind='lease' AND (held.work_id LIKE 'scrub-read:%' OR held.work_id LIKE 'subtitle-read-attest:%:63') AND ",
                live_job_interest!($job, "0", "json_extract($1,'$.now_ms')", current), ")")),
        ") AND NOT EXISTS (SELECT 1 FROM background_job_required_resources required WHERE required.job_id=", $job,
        " AND required.resource_key NOT LIKE 'source_io%' AND (SELECT COUNT(*) FROM background_job_reservations held WHERE held.resource_key=required.resource_key AND held.expires_at_ms>json_extract($1,'$.now_ms') AND held.job_id!=background_jobs.id)>=2)") };
}

/// Reserve the last node/domain reader for live demand, on every claim path.
macro_rules! claim_maintenance_admission {
    ($job:literal) => { concat!(
        "NOT EXISTS (SELECT 1 FROM background_job_required_resources required WHERE required.job_id=", $job,
        " AND required.resource_key LIKE 'source_io%' AND NOT ",
        live_job_interest!($job, "0", "json_extract($1,'$.now_ms')", current),
        " AND ",
        claim_maintenance_reader!("required.resource_key", "json_extract($1,'$.node_id')", "json_extract($1,'$.now_ms')", current,
            concat!(" AND NOT (held.owner_kind='job' AND held.work_id=", $job, ") AND NOT ", held_by_claimants_read!())), ")") };
}

/// Kinds of background work take turns at a full root or domain
/// (`reader_turns`), and output preparation gives way to a read a viewer's
/// start waits for. Work with live demand ignores both, and so does a build
/// published from a read its process already had a turn for.
macro_rules! claim_turn_admission {
    ($job:literal) => { concat!(
        "NOT EXISTS (SELECT 1 FROM background_job_required_resources required WHERE required.job_id=", $job,
        " AND (",
        super::reader_turns::claim_reader_turn!("required.resource_key",
            super::reader_turns::reader_turn_group!("background_jobs.kind"), "json_extract($1,'$.now_ms')"),
        " OR ",
        super::reader_turns::output_waits_for_start!("background_jobs.kind", "required.resource_key", "json_extract($1,'$.now_ms')"),
        ") AND NOT ",
        live_job_interest!($job, "0", "json_extract($1,'$.now_ms')", current),
        " AND NOT EXISTS (SELECT 1 FROM background_jobs builder WHERE ", builds_same_file!(), " AND ", builder_is_claimants!(), "))") };
}

pub(super) const CLAIM_SQL: &str = concat!(
    r#"
UPDATE background_jobs SET
  failed_attempts = failed_attempts + CASE WHEN state = 'running' THEN 1 ELSE 0 END,
  attempt_errors = CASE WHEN state = 'running' THEN
    "#,
    lease_expired_attempt_errors!(),
    r#" ELSE attempt_errors END,
  state = 'running', owner_node_id = json_extract($1, '$.node_id'),
  owner_boot_id = json_extract($1, '$.boot_id'), claim_id = json_extract($1, '$.claim_id'),
  fence = fence + 1, revision = revision + 1,
  lease_expires_ms = json_extract($1, '$.now_ms') + 30000,
  updated_at_ms = json_extract($1, '$.now_ms')
WHERE "#,
    claim_identity!(),
    "\n  AND ",
    claim_kind_demand!(),
    "\n  AND ",
    claim_state!(),
    "\n  AND ",
    claim_attempt_ledger!(),
    r#"
  -- The outer CAS already fixes id to this request. Bind resource lookup to
  -- that same value so SQLite pushes the identity into every UNION branch
  -- of the resource view instead of scanning all jobs under the Raft writer.
  -- Lease capacity counts until expiry plus grace, without waiting for a sweep.
  AND "#,
    claim_foreground_admission!("json_extract($1,'$.job_id')"),
    "\n  AND ",
    claim_file_admission!("json_extract($1, '$.job_id')"),
    "\n  AND ",
    claim_holder_admission!("json_extract($1, '$.job_id')"),
    r#"
  -- A second source reader is reserved for live demand. Classification uses
  -- durable consumer ownership, never the job's caller-supplied priority.
  AND "#,
    claim_maintenance_admission!("json_extract($1, '$.job_id')"),
    "\n  AND ",
    claim_turn_admission!("json_extract($1, '$.job_id')"),
    "\n"
);

/// The expired-lease running jobs one sweep pass returns to the queue: every
/// row a claim could take over except for the claimant's own admission
/// (placement, demand, not-before, source capacity), oldest lease first.
///
/// - Only a lease expired at least `EXPIRED_LEASE_SWEEP_GRACE_MS` ago on the
///   sweeper's clock (`swept_before_ms`). A claim may take over at expiry
///   because its claimant is about to run the work; the sweep only revokes,
///   so it must not revoke a live owner whose clock or renewal lags.
/// - The budget is the takeover's own (`claim_attempt_budget`), per waiter
///   for `fragment_index_build`. A row without it is the maintenance
///   command's: `maintain_jobs` settles an expired running job with no
///   attempt left terminally (`execution_abandoned`; the settlement trigger
///   records that attempt as `failed`), so the sweep never races it for the
///   same row. The waiter clause is the exact negation of that command's
///   fragment test.
/// - A lapsed index retry window is the maintenance command's as well.
/// - `cancelling` is never swept: its expiry settles to `cancelled` there.
/// - No source clause: the sweep only revokes and admits no reader. The next
///   claim of the requeued row runs full source admission, as a takeover at
///   expiry already does. The requeue does not delete the expired worker's
///   lease (`source_lease_job_settled` keeps an expired owner's lease to
///   expiry plus grace), so it stays charged to every other claim through
///   its grace on each claimant's own clock.
macro_rules! expired_lease_candidates {
    () => {
        concat!(
            r#"SELECT id FROM background_jobs WHERE state = 'running'
    AND lease_expires_ms <= json_extract($1, '$.swept_before_ms')
    AND (retry_deadline_ms = 0 OR retry_deadline_ms > json_extract($1, '$.now_ms'))
    AND "#,
            claim_attempt_budget!(),
            r#"
    AND (kind != 'fragment_index_build' OR EXISTS (SELECT 1 FROM background_job_waiters interest
      WHERE interest.job_id = background_jobs.id AND interest.state = 'pending'
        AND interest.failed_attempts + CASE WHEN interest.participation_fence = background_jobs.fence THEN 1 ELSE 0 END < interest.attempt_limit
        AND (interest.retry_deadline_ms = 0 OR interest.retry_deadline_ms > json_extract($1, '$.now_ms'))))
    AND fence < 9223372036854775807 AND revision < 9223372036854775807
    ORDER BY lease_expires_ms, id LIMIT 128"#
        )
    };
}

/// Whether a sweep pass has anything to write. The write rechecks every row.
const EXPIRED_LEASE_PENDING_SQL: &str = concat!(
    "SELECT 'true' AS result_json WHERE EXISTS (",
    expired_lease_candidates!(),
    ")"
);

/// The expired attempt ends `lease_expired`, exactly as the takeover's
/// `background_job_claim_effects` ends it. This runs first in the sweep's
/// transaction so the row's settlement trigger, which would record an
/// ordinary `retry`, finds the attempt already finished.
const EXPIRED_LEASE_ATTEMPTS_SQL: &str = concat!(
    "UPDATE background_job_attempts SET finished_at_ms = json_extract($1, '$.now_ms'), outcome = 'lease_expired'\nWHERE finished_at_ms IS NULL AND job_id IN (",
    expired_lease_candidates!(),
    ")"
);

/// The takeover's bookkeeping without the new owner: charge the expired
/// attempt, append `lease_expired`, bump fence and revision, and leave the row
/// queued with no owner, claim or lease. Leaving `running` is an ordinary
/// retry settlement to every kind trigger; for `fragment_index_build`,
/// `background_fragment_interest_failed` charges the waiters that took part
/// in the expired attempt, as the takeover's claim effects do. The policy is
/// `retry` so an expiry never inherits an earlier index-retry backoff.
const EXPIRED_LEASE_REQUEUE_SQL: &str = concat!(
    r#"UPDATE background_jobs SET
  failed_attempts = failed_attempts + 1,
  attempt_errors = "#,
    lease_expired_attempt_errors!(),
    r#",
  failure_policy = 'retry', last_error_code = 'lease_expired',
  state = 'queued', owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL,
  lease_expires_ms = NULL, fence = fence + 1, revision = revision + 1,
  updated_at_ms = json_extract($1, '$.now_ms')
WHERE id IN ("#,
    expired_lease_candidates!(),
    ")"
);

/// Returns expired-lease running jobs to the queue in bounded passes.
async fn requeue_expired_running_jobs<T: QueueSql>(
    store: &T,
    now_ms: i64,
) -> Result<(), StoreError> {
    if now_ms < 0 {
        return Err(invalid("invalid expired-lease sweep time"));
    }
    let body = encode(&serde_json::json!({
        "now_ms": now_ms,
        "swept_before_ms": now_ms.saturating_sub(EXPIRED_LEASE_SWEEP_GRACE_MS),
    }))?;
    if store
        .queue_sql(
            EXPIRED_LEASE_PENDING_SQL.to_owned(),
            body.clone(),
            false,
            false,
        )
        .await?
        .is_empty()
    {
        return Ok(());
    }
    store
        .queue_transaction(vec![
            (EXPIRED_LEASE_ATTEMPTS_SQL.to_owned(), body.clone()),
            (EXPIRED_LEASE_REQUEUE_SQL.to_owned(), body),
        ])
        .await
}

/// Why this node's applied replica says [`CLAIM_SQL`] would refuse a claim
/// (docs/cluster/CLAIM-LOCAL-VERDICT-BUILD.md §3.2): the first predicate
/// group, in the statement's order, that refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimBlock {
    /// Identity, queue state, placement, attempts or counters.
    State,
    /// The kind's own demand or configuration admission.
    KindDemand,
    /// Playback does not permit background reads, including its expiry grace.
    ForegroundWindow,
    /// Another process is building an index of the same file, and its pass
    /// builds this one from the same read.
    SameFile,
    /// The root/domain holder cap or provider slots are full.
    SourceHolders,
    /// The last node/domain reader is reserved for live demand.
    MaintenanceReader,
    /// Another group of background work wants the reader and had less of it,
    /// or this is output preparation and a read a viewer's start asked for
    /// wants the reader.
    Turn,
}

impl ClaimBlock {
    pub const ALL: [Self; 7] = [
        Self::State,
        Self::KindDemand,
        Self::ForegroundWindow,
        Self::SameFile,
        Self::SourceHolders,
        Self::MaintenanceReader,
        Self::Turn,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::KindDemand => "kind_demand",
            Self::ForegroundWindow => "foreground_window",
            Self::SameFile => "same_file",
            Self::SourceHolders => "source_holders",
            Self::MaintenanceReader => "maintenance_reader",
            Self::Turn => "turn",
        }
    }
}

/// The local claim verdict for one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct ClaimVerdict {
    /// The first refusing group; `None` when the statement would admit.
    pub block: Option<ClaimBlock>,
    /// Whether the kind-demand group holds, whatever else refuses: a caller
    /// that repairs demand (the title bind) needs it on its own.
    pub kind_demand: bool,
}

/// The local claim verdict: [`CLAIM_SQL`]'s predicate groups, each evaluated
/// once against this node's applied replica for the request's row. A
/// predicate that is NULL refuses, as in a WHERE clause. The row filter leaves
/// out exactly the rows the claim's authoritative pre-read answers without
/// proposing — missing, owner removed, another kind or payload version (by
/// column or by the payload's own tag), cancelling or cancelled, or this
/// claim's own replay — so those keep their own outcomes. No row means no
/// verdict.
const CLAIM_VERDICT_SQL: &str = concat!(
    r#"WITH groups AS MATERIALIZED (SELECT
  COALESCE(("#,
    claim_identity!(),
    "\n  AND ",
    claim_state!(),
    "\n  AND ",
    claim_attempt_ledger!(),
    r#"), 0) AS state_ok,
  COALESCE(("#,
    claim_kind_demand!(),
    r#"), 0) AS kind_ok,
  COALESCE(("#,
    claim_foreground_admission!("json_extract($1,'$.job_id')"),
    r#"), 0) AS foreground_ok,
  COALESCE(("#,
    claim_file_admission!("json_extract($1, '$.job_id')"),
    r#"), 0) AS file_ok,
  COALESCE(("#,
    claim_holder_admission!("json_extract($1, '$.job_id')"),
    r#"), 0) AS holders_ok,
  COALESCE(("#,
    claim_maintenance_admission!("json_extract($1, '$.job_id')"),
    r#"), 0) AS reader_ok,
  COALESCE(("#,
    claim_turn_admission!("json_extract($1, '$.job_id')"),
    r#"), 0) AS turn_ok
FROM background_jobs
WHERE id = json_extract($1, '$.job_id')
  AND kind = json_extract($1, '$.kind') AND payload_version = json_extract($1, '$.payload_version')
  AND json_extract(payload_json, '$.kind') IS kind
  AND state NOT IN ('cancelling','cancelled')
  AND (owner_node_id IS NULL OR claim_id IS NOT json_extract($1, '$.claim_id'))
  AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id')))
SELECT json_object('block', CASE WHEN NOT state_ok THEN 'state' WHEN NOT kind_ok THEN 'kind_demand'
    WHEN NOT foreground_ok THEN 'foreground_window' WHEN NOT file_ok THEN 'same_file' WHEN NOT holders_ok THEN 'source_holders'
    WHEN NOT reader_ok THEN 'maintenance_reader' WHEN NOT turn_ok THEN 'turn' END,
  'kind_demand', json(CASE WHEN kind_ok THEN 'true' ELSE 'false' END)) AS result_json
FROM groups"#
);

/// The claim statement's row predicates for a listed job (plan §3.1): kind
/// demand, state and the three source groups, evaluated for `job` without a
/// claim request. An `admissible_only` listing on a replica never offers a
/// job the statement would refuse, so a claim pass blocked behind a held
/// source lists nothing and proposes nothing. The identity and attempt-ledger groups need the claim's
/// own revision and id and stay with the statement. The job-level predicates
/// the listing already spells out beside its interest join stay too; they
/// are the same predicates, and they let SQLite narrow by index first.
const CANDIDATE_ADMISSION_SQL: &str = concat!(
    r#"EXISTS (SELECT 1 FROM background_jobs WHERE background_jobs.id = job.id
  AND "#,
    claim_kind_demand!(),
    "\n  AND ",
    claim_state!(),
    "\n  AND ",
    claim_foreground_admission!("background_jobs.id"),
    "\n  AND ",
    claim_file_admission!("background_jobs.id"),
    "\n  AND ",
    claim_holder_admission!("background_jobs.id"),
    "\n  AND ",
    claim_maintenance_admission!("background_jobs.id"),
    "\n  AND ",
    claim_turn_admission!("background_jobs.id"),
    ")"
);

/// The keys on which the asked jobs (`$1.jobs`) wait for a reader, with
/// their group, for [`BackgroundJobStore::want_reader_for_jobs`]: due work
/// this node could claim but for taken readers or another group's turn.
/// Keys whose want is fresh are left out.
fn wanted_job_keys_sql() -> String {
    let now = "json_extract($1,'$.now_ms')";
    let group = super::reader_turns::reader_want_group!("background_jobs.kind");
    let key = "required.resource_key";
    format!(
        "SELECT DISTINCT json_object('key',{key},'grp',{group},'joins',{joins}) AS result_json
        FROM background_jobs JOIN background_job_required_resources required ON required.job_id=background_jobs.id
        WHERE background_jobs.id IN (SELECT value FROM json_each($1,'$.jobs')) AND {group} IS NOT NULL
          AND {blocked} AND {stale} AND NOT ({group}={soundtracks} AND {checking})
          AND NOT {live} AND {admissible}",
        joins = super::reader_turns::starts_uncharged_wait(key, group, now),
        soundtracks = super::reader_turns::SOUNDTRACK_GROUP,
        checking = super::reader_turns::start_read_holds(key, now),
        blocked = super::reader_turns::blocked_key(key, group, "json_extract($1,'$.node_id')", now),
        stale = super::reader_turns::want_is_stale(key, group, now),
        live = live_job_interest!("background_jobs.id", "0", "json_extract($1,'$.now_ms')", current),
        admissible = concat!(
            claim_kind_demand!(),
            "\n  AND ",
            claim_state!(),
            "\n  AND ",
            claim_foreground_admission!("background_jobs.id"),
            "\n  AND ",
            claim_file_admission!("background_jobs.id")
        ),
    )
}

/// At most [`WAITING_JOBS_PER_KEY`] queued jobs of `$1.kind` for each key that
/// kind has to wait on, for [`BackgroundJobStore::jobs_waiting_for_reader`]:
/// oldest first from the key's cursor in `$1.after`, then round to the ones
/// before it.
fn waiting_jobs_sql() -> String {
    let now = "json_extract($1,'$.now_ms')";
    format!(
        "WITH {wanted}
        SELECT json_object('key',wanted_key,'job',{JOB_JSON}) AS result_json FROM (
          SELECT background_jobs.*,wanted.resource_key AS wanted_key,
            ROW_NUMBER() OVER (PARTITION BY wanted.resource_key ORDER BY
              EXISTS(SELECT 1 FROM json_each($1,'$.after') cursor WHERE cursor.key=wanted.resource_key
                AND (background_jobs.created_at_ms,background_jobs.id)
                  <(json_extract(cursor.value,'$.created_at_ms'),json_extract(cursor.value,'$.id'))),
              created_at_ms,id) AS nth
          FROM wanted CROSS JOIN background_jobs
          WHERE kind=json_extract($1,'$.kind') AND payload_version=1 AND state='queued'
            AND EXISTS (SELECT 1 FROM background_job_required_resources required
              WHERE required.job_id=background_jobs.id AND required.resource_key=wanted.resource_key)
            AND NOT {live} AND {admissible})
        WHERE nth<={WAITING_JOBS_PER_KEY} ORDER BY wanted_key,nth",
        wanted = super::reader_turns::wanted_keys_cte(
            super::reader_turns::reader_want_group!("json_extract($1,'$.kind')"),
            "json_extract($1,'$.node_id')",
            now
        ),
        live = live_job_interest!("background_jobs.id", "0", "json_extract($1,'$.now_ms')", current),
        admissible = concat!(
            claim_kind_demand!(),
            "\n  AND ",
            claim_state!(),
            "\n  AND ",
            claim_foreground_admission!("background_jobs.id"),
            "\n  AND ",
            claim_file_admission!("background_jobs.id")
        ),
    )
}

/// Jobs one key offers to [`BackgroundJobStore::jobs_waiting_for_reader`] in
/// one call. The caller checks each against its node, so this bounds a pass.
pub const WAITING_JOBS_PER_KEY: usize = 128;

/// Where a key's next [`BackgroundJobStore::jobs_waiting_for_reader`] starts:
/// at this job, or the first one after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReaderWaitCursor {
    pub created_at_ms: i64,
    pub id: String,
}

/// A queued job and a key with no reader for it.
#[derive(Debug, Clone, Deserialize)]
pub struct ReaderWait {
    pub key: String,
    pub job: BackgroundJob,
}

/// What every listing requires of a job, on either backend and whether or
/// not the caller asked for an admissible listing: the subtitle-extraction
/// demand the listing has always applied.
const CANDIDATE_BASE_SQL: &str = concat!(
    "EXISTS (SELECT 1 FROM background_jobs WHERE background_jobs.id = job.id\n  AND ",
    claim_subtitle_extract_demand!(),
    ")"
);

/// The candidate listing, with `admission` as one more predicate on each
/// listed job: [`CANDIDATE_BASE_SQL`], or [`CANDIDATE_ADMISSION_SQL`] (which
/// includes it through the kind-demand group) for an admissible listing.
///
/// `front` says whether `background_job_admin_priorities` is installed. A job
/// an administrator moved to the front ranks above every other (rank 7), so
/// any eligible node claims it next; the cursor carries that rank. A paused
/// group's jobs are never listed: the claim would refuse them.
fn candidate_listing_sql(admission: &str, front: bool) -> String {
    let front = if front {
        "EXISTS (SELECT 1 FROM background_job_admin_priorities fronted WHERE fronted.job_id = job.id)"
    } else {
        "0"
    };
    let paused = job_paused_sql!("job", "job.kind");
    format!(
        r#"WITH selection AS (
                SELECT COALESCE(json_extract($1, '$.after.selected_at_ms'), json_extract($1, '$.now_ms')) AS selected_at_ms
            ), recent AS (
                SELECT job.priority FROM background_job_attempts attempt JOIN background_jobs job ON job.id = attempt.job_id
                WHERE attempt.owner_node_id = json_extract($1, '$.node_id')
                  AND job.kind IN (SELECT value FROM json_each($1, '$.kinds'))
                  AND attempt.outcome IN ('succeeded','failed','cancelled')
                  AND attempt.finished_at_ms <= (SELECT selected_at_ms FROM selection)
                ORDER BY attempt.finished_at_ms DESC, attempt.job_id, attempt.fence DESC LIMIT 8
            ), fairness AS (
                SELECT COALESCE(json_extract($1, '$.after.fairness_floor'),
                    CASE WHEN COUNT(*) = 8 THEN MIN(priority) ELSE 0 END) AS fairness_floor FROM recent
            ), interests AS (
                SELECT waiter.job_id, waiter.state, waiter.not_before_ms, waiter.retry_deadline_ms,
                    waiter.deadline_ms, waiter.failed_attempts, waiter.attempt_limit, waiter.participation_fence,
                    CASE WHEN waiter.request_scope LIKE 'user:%' THEN waiter.request_scope
                        WHEN COALESCE(item.library_id, json_extract(job.payload_json, '$.library_id')) IS NOT NULL
                        THEN 'library:' || COALESCE(item.library_id, json_extract(job.payload_json, '$.library_id'))
                        ELSE waiter.request_scope END AS scheduling_scope
                FROM background_job_waiters waiter JOIN background_jobs job ON job.id = waiter.job_id
                LEFT JOIN files file ON file.id = json_extract(job.payload_json, '$.file_id')
                LEFT JOIN items item ON item.id = file.item_id
            ), scope_usage AS (
                SELECT interest.scheduling_scope, MAX(attempt.started_at_ms) AS last_claim_ms
                FROM interests interest JOIN background_job_attempts attempt ON attempt.job_id = interest.job_id
                WHERE attempt.owner_node_id = json_extract($1, '$.node_id')
                    AND attempt.started_at_ms <= (SELECT selected_at_ms FROM selection)
                GROUP BY interest.scheduling_scope
            ), eligible AS (
                SELECT job.id, MIN(COALESCE(usage.last_claim_ms, 0)) AS scope_last_claim_ms
                FROM background_jobs job JOIN interests interest ON interest.job_id = job.id
                LEFT JOIN scope_usage usage ON usage.scheduling_scope = interest.scheduling_scope
                WHERE job.kind IN (SELECT value FROM json_each($1, '$.kinds')) AND job.payload_version = 1
                    AND {admission}
                    AND NOT {paused}
                    AND (job.target_node_id IS NULL OR job.target_node_id = json_extract($1, '$.node_id'))
                    AND (job.state = 'queued' OR (job.state = 'running' AND job.lease_expires_ms <= json_extract($1, '$.now_ms')))
                    AND (job.retry_deadline_ms = 0 OR job.retry_deadline_ms > json_extract($1, '$.now_ms'))
                    AND job.not_before_ms <= json_extract($1, '$.now_ms')
                    AND interest.state = 'pending' AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract($1, '$.now_ms'))
                    AND (job.kind != 'fragment_index_build' OR (
                        interest.not_before_ms <= json_extract($1, '$.now_ms')
                        AND (interest.retry_deadline_ms = 0 OR interest.retry_deadline_ms > json_extract($1, '$.now_ms'))
                        AND interest.failed_attempts + CASE WHEN job.state = 'running'
                          AND interest.participation_fence = job.fence THEN 1 ELSE 0 END < interest.attempt_limit))
                GROUP BY job.id
            ), ranked AS (
                SELECT job.*, eligible.scope_last_claim_ms, selection.selected_at_ms, fairness.fairness_floor,
                    {front} AS fronted,
                    CASE WHEN {front} THEN 7 WHEN job.priority = 3 THEN 6 WHEN job.priority < fairness.fairness_floor THEN 5
                        ELSE job.priority * 2 END AS selection_rank
                FROM background_jobs job JOIN eligible ON eligible.id = job.id CROSS JOIN fairness CROSS JOIN selection
            )
            SELECT json_object('job', {JOB_JSON}, 'scope_last_claim_ms', scope_last_claim_ms,
                'selected_at_ms', selected_at_ms, 'fairness_floor', fairness_floor,
                'front', json(CASE WHEN fronted THEN 'true' ELSE 'false' END)) AS result_json FROM ranked
            WHERE json_extract($1, '$.after') IS NULL
                OR selection_rank < CASE WHEN json_extract($1, '$.after.front') THEN 7 WHEN json_extract($1, '$.after.priority') = 3 THEN 6
                    WHEN json_extract($1, '$.after.priority') < fairness_floor THEN 5 ELSE json_extract($1, '$.after.priority') * 2 END
                OR (selection_rank = CASE WHEN json_extract($1, '$.after.front') THEN 7 WHEN json_extract($1, '$.after.priority') = 3 THEN 6
                    WHEN json_extract($1, '$.after.priority') < fairness_floor THEN 5 ELSE json_extract($1, '$.after.priority') * 2 END
                  AND (scope_last_claim_ms, created_at_ms, id) > (json_extract($1, '$.after.scope_last_claim_ms'),
                    json_extract($1, '$.after.created_at_ms'), json_extract($1, '$.after.id')))
            ORDER BY selection_rank DESC, scope_last_claim_ms, created_at_ms, id LIMIT json_extract($1, '$.limit') + 1"#
    )
}

/// The claim statement and the queries assembled from its fragments, for the
/// differential test in `tests/claim_local_verdict.rs`. Fixtures only.
#[cfg(feature = "fixtures")]
#[doc(hidden)]
pub mod claim_sql_fixture {
    pub const CLAIM_SQL: &str = super::CLAIM_SQL;
    pub const CLAIM_VERDICT_SQL: &str = super::CLAIM_VERDICT_SQL;

    #[must_use]
    pub fn candidate_listing_sql(admissible: bool) -> String {
        super::candidate_listing_sql(
            if admissible {
                super::CANDIDATE_ADMISSION_SQL
            } else {
                super::CANDIDATE_BASE_SQL
            },
            true,
        )
    }
}

/// How a claim attempt ended, beside its [`ClaimOutcome`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimPath {
    /// [`CLAIM_SQL`] was proposed.
    Proposed,
    /// The authoritative pre-read answered (missing, replayed, cancelled or
    /// unsupported) without a proposal.
    Settled,
    /// This node's replica showed the statement would refuse: no pre-read
    /// and no proposal. The outcome is [`ClaimOutcome::Contended`].
    Skipped(ClaimBlock),
}

/// A claim's outcome and how it was reached.
#[derive(Debug, Clone)]
pub struct ClaimAttempt {
    pub outcome: ClaimOutcome,
    pub path: ClaimPath,
}

/// The local verdict for `request` (`body` is its encoding): `Some` only
/// when this process has an applied replica holding the row. A stale verdict
/// is safe either way (plan §3.3): a stale block is re-evaluated on the next
/// pass, a stale admit costs the one refused proposal of today. A local read
/// error is no verdict.
async fn local_claim_verdict<T: QueueSql + ?Sized>(store: &T, body: &str) -> Option<ClaimVerdict> {
    match store
        .local_replica_sql(CLAIM_VERDICT_SQL.to_owned(), body.to_owned())
        .await
    {
        Ok(Some(rows)) => rows.first().and_then(|row| decode(row).ok()),
        Ok(None) => None,
        Err(error) => {
            tracing::debug!(%error, "local claim verdict unavailable; proposing");
            None
        }
    }
}

/// [`BackgroundJobStore::claim_job`], reporting how it ended. On a process
/// with an applied replica the local verdict runs first, and a claim the
/// replica shows the statement refusing is neither pre-read nor proposed.
async fn claim_attempt<T: QueueSql + ?Sized>(
    store: &T,
    request: ClaimJob,
) -> Result<ClaimAttempt, StoreError> {
    request.validate()?;
    let body = encode(&request)?;
    if let Some(block) = local_claim_verdict(store, &body)
        .await
        .and_then(|verdict| verdict.block)
    {
        return Ok(ClaimAttempt {
            outcome: ClaimOutcome::Contended,
            path: ClaimPath::Skipped(block),
        });
    }
    let settled = |outcome| {
        Ok(ClaimAttempt {
            outcome,
            path: ClaimPath::Settled,
        })
    };
    // Replaying an acknowledged or ambiguous claim must return its current
    // identity, not compete for a fresh fence. Never adopt another boot.
    let previous = store.queue_sql(
        format!("SELECT json_object('job', json({JOB_JSON}), 'resources_current', {CLAIM_RESOURCE_SNAPSHOT}) AS result_json FROM background_jobs WHERE id = json_extract($1, '$.job_id') AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id'))"),
        body.clone(), false, true,
    ).await?;
    let Some(previous) = previous.first() else {
        return settled(ClaimOutcome::ExpiredOrPruned);
    };
    let snapshot: ClaimSnapshot = decode(previous)?;
    let previous = snapshot.job;
    if previous.payload_version != request.payload_version
        || previous
            .supported_payload()
            .map(|payload| payload.kind())
            .ok()
            != Some(request.kind)
    {
        return settled(ClaimOutcome::Unsupported);
    }
    if let Some(token) = &previous.token {
        if token.claim_id == request.claim_id {
            return settled(
                if snapshot.resources_current == 1
                    && previous.state == JobState::Running
                    && token.node_id == request.node_id
                    && token.boot_id == request.boot_id
                    && token.lease_expires_ms > request.now_ms
                    && (previous.retry_deadline_ms == 0
                        || previous.retry_deadline_ms > request.now_ms)
                {
                    ClaimOutcome::Claimed {
                        job: Box::new(previous),
                    }
                } else {
                    ClaimOutcome::ExpiredOrPruned
                },
            );
        }
    }
    if matches!(previous.state, JobState::Cancelling | JobState::Cancelled) {
        return settled(ClaimOutcome::Cancelled);
    }
    let rows = store
        .queue_sql(
            format!("{CLAIM_SQL} RETURNING {JOB_JSON} AS result_json"),
            body,
            true,
            true,
        )
        .await?;
    let outcome = match rows.first() {
        Some(row) => ClaimOutcome::Claimed { job: decode(row)? },
        None => ClaimOutcome::Contended,
    };
    if let ClaimOutcome::Claimed { job } = &outcome {
        clear_front(store, &job.id).await;
    }
    Ok(ClaimAttempt {
        outcome,
        path: ClaimPath::Proposed,
    })
}

/// "Move to front" puts a job first once, for its next start: the claim that
/// starts it takes it off the front. Without this a fronted job that yields,
/// retries or loses its lease would stay ranked above playback forever (the
/// row is otherwise removed only with the job). Best effort: a failed delete
/// leaves the job fronted until its next claim clears it.
async fn clear_front<T: QueueSql + ?Sized>(store: &T, job_id: &str) {
    if !matches!(
        store.enhancement_admin_priority_schema_ready().await,
        Ok(true)
    ) {
        return;
    }
    let body = match encode(&serde_json::json!({"id": job_id})) {
        Ok(body) => body,
        Err(_) => return,
    };
    if let Err(error) = store
        .queue_sql(
            "DELETE FROM background_job_admin_priorities WHERE job_id = json_extract($1, '$.id') \
             RETURNING 'true' AS result_json"
                .into(),
            body,
            true,
            true,
        )
        .await
    {
        tracing::debug!(%error, job_id, "clearing a claimed job's front position");
    }
}

pub(super) const RENEW_SQL: &str = r#"
WITH inputs AS (
  SELECT token.value AS token, json_extract($1, '$.now_ms') AS now_ms
  FROM json_each($1, '$.tokens') token
), outcomes AS (
  SELECT CASE WHEN job.id IS NOT NULL THEN json_object('outcome', 'renewed',
    'token', json_object('job_id', job.id, 'node_id', job.owner_node_id,
      'boot_id', job.owner_boot_id, 'claim_id', job.claim_id, 'fence', job.fence,
      'revision', job.revision + 1, 'lease_expires_ms', now_ms + 30000))
  ELSE json_object('outcome', 'lost_ownership', 'job_id', json_extract(token, '$.job_id')) END AS result
  FROM inputs LEFT JOIN background_jobs job ON job.id = json_extract(token, '$.job_id')
    AND job.owner_node_id = json_extract(token, '$.node_id')
    AND job.owner_boot_id = json_extract(token, '$.boot_id')
    AND job.claim_id = json_extract(token, '$.claim_id') AND job.fence = json_extract(token, '$.fence')
    AND job.revision = json_extract(token, '$.revision')
    AND job.lease_expires_ms = json_extract(token, '$.lease_expires_ms')
    AND job.lease_expires_ms > now_ms AND job.state = 'running'
            AND NOT EXISTS (SELECT 1 FROM background_job_required_resources required
                WHERE required.job_id = job.id AND NOT EXISTS (
                    SELECT 1 FROM background_job_reservations held
                    WHERE held.job_id = job.id AND held.fence = job.fence
                        AND held.resource_key = required.resource_key
                        AND held.expires_at_ms >= job.lease_expires_ms)
                  AND NOT EXISTS(SELECT 1 FROM background_source_pauses paused,json_each(paused.resource_keys_json) resource
                    WHERE paused.job_id=job.id AND paused.fence=job.fence AND paused.node_id=job.owner_node_id
                      AND paused.boot_id=job.owner_boot_id AND paused.claim_id=job.claim_id AND paused.phase='paused'
                      AND resource.value=required.resource_key))
    AND (job.retry_deadline_ms = 0 OR job.retry_deadline_ms > now_ms)
    AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || job.owner_node_id)
    AND job.revision < 9223372036854775807
)
INSERT INTO background_job_lifecycle_commands (id, operation, request_json, result_json)
SELECT json_extract($1, '$.tokens[0].claim_id'), 'renew', $1,
  COALESCE(json_group_array(json(result)), '[]') FROM outcomes
RETURNING result_json
"#;

const SETTLE_SQL: &str = r#"
UPDATE background_jobs SET
  state = CASE json_extract($1, '$.settlement.disposition')
    WHEN 'yield' THEN 'queued'
    WHEN 'retry' THEN CASE WHEN kind = 'fragment_index_build' THEN 'queued' WHEN failed_attempts + 1 >= attempt_limit THEN 'failed' ELSE 'queued' END
    WHEN 'fail' THEN CASE WHEN kind = 'fragment_index_build' THEN 'queued' ELSE 'failed' END
    WHEN 'stop' THEN 'cancelled' WHEN 'cancel' THEN 'cancelled' END,
  failed_attempts = failed_attempts + CASE WHEN json_extract($1, '$.settlement.disposition') IN ('retry','fail') THEN 1 ELSE 0 END,
  failure_policy = COALESCE(json_extract($1, '$.failure_policy'), CASE json_extract($1, '$.settlement.disposition')
    WHEN 'retry' THEN 'retry' WHEN 'fail' THEN 'terminal' END),
  not_before_ms = COALESCE(json_extract($1, '$.settlement.not_before_ms'), not_before_ms),
  checkpoint_json = CASE WHEN json_extract($1, '$.settlement.disposition') = 'yield'
      AND json_type(checkpoint_json, '$.source_attestation') = 'object'
    THEN json_set((
CASE WHEN json_extract($1, '$.settlement.disposition') != 'yield' THEN checkpoint_json
    WHEN json_extract(checkpoint_json, '$.effective_recipe_hash') IS NOT NULL THEN json_set(
      CASE WHEN json_type($1, '$.settlement.checkpoint') = 'object' THEN json_extract($1, '$.settlement.checkpoint')
        ELSE checkpoint_json END,
      '$.effective_recipe_hash', json_extract(checkpoint_json, '$.effective_recipe_hash'),
      '$.recipe_node_id', json_extract(checkpoint_json, '$.recipe_node_id'))
    ELSE COALESCE(json_extract($1, '$.settlement.checkpoint'), checkpoint_json) END), '$.source_attestation', json_extract(checkpoint_json, '$.source_attestation'))
    ELSE CASE WHEN json_extract($1, '$.settlement.disposition') != 'yield' THEN checkpoint_json
    WHEN json_extract(checkpoint_json, '$.effective_recipe_hash') IS NOT NULL THEN json_set(
      CASE WHEN json_type($1, '$.settlement.checkpoint') = 'object' THEN json_extract($1, '$.settlement.checkpoint')
        ELSE checkpoint_json END,
      '$.effective_recipe_hash', json_extract(checkpoint_json, '$.effective_recipe_hash'),
      '$.recipe_node_id', json_extract(checkpoint_json, '$.recipe_node_id'))
    ELSE COALESCE(json_extract($1, '$.settlement.checkpoint'), checkpoint_json) END END,
  retry_deadline_ms = COALESCE(json_extract($1, '$.retry_deadline_ms'), retry_deadline_ms),
  index_diagnostic_json = COALESCE(json_extract($1, '$.index_diagnostic_json'), index_diagnostic_json),
  attempt_errors = CASE WHEN json_extract($1, '$.settlement.disposition') IN ('retry','fail') THEN
    CASE WHEN length(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || COALESCE(json_extract($1, '$.attempt_error'), json_extract($1, '$.settlement.error_code'))) <= 2048 THEN attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || COALESCE(json_extract($1, '$.attempt_error'), json_extract($1, '$.settlement.error_code')) ELSE 'history_compacted,' || substr(substr(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || COALESCE(json_extract($1, '$.attempt_error'), json_extract($1, '$.settlement.error_code')), -1800), instr(substr(attempt_errors || CASE WHEN attempt_errors = '' THEN '' ELSE ',' END || COALESCE(json_extract($1, '$.attempt_error'), json_extract($1, '$.settlement.error_code')), -1800), ',') + 1) END ELSE attempt_errors END,
  last_error_code = json_extract($1, '$.settlement.error_code'),
  owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
  revision = revision + 1, updated_at_ms = json_extract($1, '$.now_ms')
WHERE id = json_extract($1, '$.token.job_id')
  AND owner_node_id = json_extract($1, '$.token.node_id')
  AND owner_boot_id = json_extract($1, '$.token.boot_id')
  AND claim_id = json_extract($1, '$.token.claim_id')
  AND fence = json_extract($1, '$.token.fence')
  AND revision = json_extract($1, '$.token.revision')
  AND lease_expires_ms = json_extract($1, '$.token.lease_expires_ms')
  AND lease_expires_ms > json_extract($1, '$.now_ms')
  AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || owner_node_id)
  AND revision < 9223372036854775807
  AND ((state = 'running' AND json_extract($1, '$.settlement.disposition') != 'cancel')
    OR (state = 'cancelling' AND json_extract($1, '$.settlement.disposition') = 'cancel'))
"#;

/// A root-readable worker reports whether it can acquire its complete local
/// library admission, or is waiting for the one heavy permit to turn over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryTurnCapacity {
    Available,
    HeavyOccupied,
    Unavailable,
}

/// [`BackgroundJobs::hdr10plus_generation_counts`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hdr10PlusGenerationCounts {
    pub scanned: i64,
    pub failed: i64,
    pub waiting_on_storage: i64,
}

/// Closed registry. Supporting a payload version is an execution constraint,
/// never a fleet-wide enablement prerequisite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    TranscodePrepare,
    CopyOutputPrepare,
    EncodedOutputPrepare,
    FragmentIndexBuild,
    SplitTrueHdPrepare,
    AudioPacketPrepare,
    /// Canonical publication consumes verified bytes, never original media.
    FragmentIndexPublish,
    ArtifactHydrate,
    SubtitleExtract,
    SubtitleTranscribe,
    SubtitleTranscribeManaged,
    SubtitleModelOperation,
    SubtitleTranslationPrepare,
    SubtitleTranslationRange,
    SubtitleTextTranslate,
    /// Separate from legacy extraction-capable workers during rolling upgrades.
    SubtitleTextTranslateArtifact,
    SubtitleTextModelOperation,
    LibraryScan,
    MetadataRefresh,
    ArtifactVerify,
    ArtworkDerivative,
    SemanticEmbedding,
    MediaProbe,
    DvTitleScan,
    DvLevelsScan,
    /// Whether two soundtracks of a source are one program: decodes centre
    /// channels over windows of the title (`scan::audio_equivalence`).
    AudioEquivalenceScan,
    /// F+ curve fit of a Profile 7 FEL title: decodes the whole title on the CPU.
    DvRefit,
    /// Generated HDR10+ for a Dolby Vision title: reads its RPUs and decodes
    /// its base layer, so it holds a background source reader like a levels
    /// scan.
    Hdr10plusGeneration,
}

impl JobKind {
    /// Immutable-result kinds: the artifact-only claim interface accepts
    /// them, and they never own catalogue scans or provider passes. Every
    /// publication still uses its typed transaction. Which of them a learner
    /// may run is [`Self::permits_learner_execution`].
    pub const fn permits_artifact_execution(self) -> bool {
        match self {
            Self::TranscodePrepare
            | Self::CopyOutputPrepare
            | Self::EncodedOutputPrepare
            | Self::FragmentIndexBuild
            | Self::SplitTrueHdPrepare
            | Self::AudioPacketPrepare
            | Self::FragmentIndexPublish
            | Self::ArtifactHydrate
            | Self::SubtitleTranscribe
            | Self::SubtitleTranscribeManaged
            | Self::SubtitleModelOperation
            | Self::SubtitleTranslationPrepare
            | Self::SubtitleTranslationRange
            | Self::SubtitleTextTranslate
            | Self::SubtitleTextTranslateArtifact
            | Self::SubtitleTextModelOperation
            | Self::SubtitleExtract
            | Self::ArtifactVerify
            | Self::ArtworkDerivative
            | Self::SemanticEmbedding
            | Self::MediaProbe
            | Self::DvTitleScan
            | Self::DvRefit => true,
            Self::LibraryScan
            | Self::MetadataRefresh
            | Self::DvLevelsScan
            | Self::Hdr10plusGeneration => false,
            // A catalogue graft, like the levels pass.
            Self::AudioEquivalenceScan => false,
        }
    }

    /// AI subtitle work: speech recognition, translation, and the model
    /// installs and self-tests behind them. Embedded-track extraction
    /// (`SubtitleExtract`) demuxes text the file already carries and is not
    /// AI work.
    pub const fn is_ai_subtitle(self) -> bool {
        matches!(
            self,
            Self::SubtitleTranscribe
                | Self::SubtitleTranscribeManaged
                | Self::SubtitleModelOperation
                | Self::SubtitleTranslationPrepare
                | Self::SubtitleTranslationRange
                | Self::SubtitleTextTranslate
                | Self::SubtitleTextTranslateArtifact
                | Self::SubtitleTextModelOperation
        )
    }

    /// Whether a committed, ready learner may run this kind: an immutable
    /// result that is not AI subtitle work. The owner ruled on 2026-12-19
    /// that the learner, the cluster's slowest and most loaded node, does no
    /// AI subtitle work; voters own it.
    pub const fn permits_learner_execution(self) -> bool {
        self.permits_artifact_execution() && !self.is_ai_subtitle()
    }
}

/// A learner never runs AI subtitle work, but every AI subtitle kind stays
/// claimable through the artifact-only interface on a voter, and the
/// learner keeps its other immutable work, plain extraction included.
#[cfg(test)]
#[test]
fn learner_execution_excludes_ai_subtitle_kinds_only() {
    for kind in [
        JobKind::SubtitleTranscribe,
        JobKind::SubtitleTranscribeManaged,
        JobKind::SubtitleModelOperation,
        JobKind::SubtitleTranslationPrepare,
        JobKind::SubtitleTranslationRange,
        JobKind::SubtitleTextTranslate,
        JobKind::SubtitleTextTranslateArtifact,
        JobKind::SubtitleTextModelOperation,
    ] {
        assert!(kind.is_ai_subtitle(), "{kind:?}");
        assert!(!kind.permits_learner_execution(), "{kind:?}");
        assert!(kind.permits_artifact_execution(), "{kind:?}");
    }
    for kind in [
        JobKind::SubtitleExtract,
        JobKind::FragmentIndexBuild,
        JobKind::TranscodePrepare,
        JobKind::ArtifactHydrate,
        JobKind::MediaProbe,
    ] {
        assert!(!kind.is_ai_subtitle(), "{kind:?}");
        assert!(kind.permits_learner_execution(), "{kind:?}");
    }
    for kind in [JobKind::LibraryScan, JobKind::MetadataRefresh] {
        assert!(!kind.permits_learner_execution(), "{kind:?}");
    }
}

/// Bounded logical copy inputs, never a SessionRequest or execution authority.
/// The worker re-resolves these against its held physical source before work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyOutputProfile {
    H264Sdr1440P30V1,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyOutputIntent {
    pub target_node_id: String,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub audio_claim: Option<crate::playback::audio::AudioClaim>,
    pub audio_delivery: crate::playback::audio::AudioDelivery,
    pub aac: bool,
    pub preserve_dolby_vision: bool,
    pub convert_dolby_vision: bool,
    pub hdr10_requested: bool,
    pub grade: crate::transcode::OutputGrade,
    pub normalized_geometry: bool,
    pub profile: Option<CopyOutputProfile>,
    pub width: u32,
    pub height: u32,
    pub video_identity: String,
    pub pipeline_identity: String,
}

impl CopyOutputIntent {
    pub fn valid(&self) -> bool {
        identifier(&self.target_node_id)
            && self.audio_index.is_none_or(|index| index >= 0)
            && (-15_000..=15_000).contains(&self.audio_offset_ms)
            && self
                .audio_claim
                .as_ref()
                .is_none_or(|claim| claim.valid_snapshot())
            && self.audio_delivery.valid_snapshot()
            && (!self.convert_dolby_vision || self.preserve_dolby_vision)
            && (1..=16_384).contains(&self.width)
            && (1..=16_384).contains(&self.height)
            // segplan::argv_fingerprint is a 16-hex FNV identity, not SHA256.
            // Keep the original 64-hex accepted shape for v1 callers; neither
            // is authority: the worker recomputes the actual video identity.
            && (digest(&self.video_identity)
                || (self.video_identity.len() == 16
                    && self.video_identity.bytes().all(|byte| {
                        byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
                    })))
            && digest(&self.pipeline_identity)
    }
}

/// Exact selected encoded delivery inputs. Digests are equality constraints,
/// not producer, filesystem or retained-output authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodedOutputIntent {
    pub target_node_id: String,
    pub target_height: u32,
    pub requested_height: Option<u32>,
    pub copy_for_burn: Option<(bool, bool, bool)>,
    pub audio_index: Option<i64>,
    pub audio_offset_ms: i64,
    pub audio_claim: crate::playback::audio::AudioClaim,
    pub audio_delivery: crate::playback::audio::AudioDelivery,
    pub subtitle_burn: Option<i64>,
    pub subtitle_digest: Option<String>,
    pub hdr10_requested: bool,
    pub grade: crate::transcode::OutputGrade,
    pub normalized_geometry: bool,
    pub profile: Option<CopyOutputProfile>,
    pub width: u32,
    pub height: u32,
    pub plan_digest: String,
    pub executable_digest: String,
    pub engine_digest: String,
    pub candidate_id: Option<crate::playback::candidate::CandidateId>,
    pub candidate_digest: Option<[u8; 32]>,
}

impl EncodedOutputIntent {
    pub fn valid(&self) -> bool {
        identifier(&self.target_node_id)
            && (2..=8_640).contains(&self.target_height)
            && match (self.requested_height, self.copy_for_burn) {
                (Some(height), None) => (1..=8_640).contains(&height),
                (None, Some((_, preserve, convert))) => {
                    self.subtitle_burn.is_some() && (!convert || preserve)
                }
                _ => false,
            }
            && self.audio_index.is_none_or(|index| index >= 0)
            && (-15_000..=15_000).contains(&self.audio_offset_ms)
            && self.audio_claim.valid_snapshot()
            && self.audio_delivery.valid_snapshot()
            && self.subtitle_burn.is_none_or(|index| index >= 0)
            && self.subtitle_burn.is_some() == self.subtitle_digest.is_some()
            && self
                .subtitle_digest
                .as_ref()
                .is_none_or(|value| digest(value))
            && (1..=16_384).contains(&self.width)
            && (1..=16_384).contains(&self.height)
            && digest(&self.plan_digest)
            && digest(&self.executable_digest)
            && digest(&self.engine_digest)
            && match (self.candidate_id, self.candidate_digest) {
                (None, None) => !self.normalized_geometry && self.profile.is_none(),
                (Some(id), Some(value)) => {
                    id == crate::playback::candidate::CandidateId::for_recipe_digest(value)
                }
                _ => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
/// Closed payloads contain identifiers, never executable text or caller-selected paths.
pub enum JobPayload {
    EncodedOutputPrepare {
        encoded_output_version: u16,
        file_id: i64,
        source_generation: String,
        source_size: i64,
        source_mtime: i64,
        source_object_version: String,
        policy_generation: String,
        intent: EncodedOutputIntent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        candidate_catalog: Option<serde_json::Value>,
        scratch_bytes: i64,
        reason: String,
    },
    CopyOutputPrepare {
        copy_output_version: u16,
        file_id: i64,
        source_generation: String,
        source_size: i64,
        source_mtime: i64,
        source_object_version: String,
        policy_generation: String,
        intent: CopyOutputIntent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        candidate_catalog: Option<serde_json::Value>,
        scratch_bytes: i64,
        reason: String,
    },
    TranscodePrepare {
        file_id: i64,
        source_generation: String,
        source_size: i64,
        source_mtime: i64,
        recipe_key: String,
        target_height: u32,
        policy_generation: String,
        requirements: crate::domain::PretranscodeRequirements,
        reason: String,
    },
    FragmentIndexBuild {
        file_id: i64,
        source_generation: String,
        source_size: i64,
        source_mtime: i64,
        source_sha256: String,
        cache_key: String,
        pipeline_digest: String,
    },
    /// A node-local immutable seed holds the exact indexed video plan.
    /// The worker revalidates the held source and seed before producing audio.
    SplitTrueHdPrepare {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        source_object_version: String,
        demand_key: String,
        target_node_id: String,
    },
    AudioPacketPrepare {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        source_object_version: String,
        demand_key: String,
        contract: String,
        target_node_id: String,
    },
    /// Engine provenance never participates in contract identity or dedupe.
    FragmentIndexPublish {
        publication_version: u32,
        source_key: String,
        catalog_namespace: String,
        init_contract_sha256: String,
        expected_head_epoch: i64,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        origin_node_id: String,
        object_version: String,
        coordinator_request_id: String,
        coordinator_fence: i64,
        requested_generation: String,
        contract_version: u32,
        output_contract_sha256: String,
        source_sha256: String,
        blob_sha256: String,
        bytes: i64,
        cache_key: String,
        producer_engine_sha256: String,
    },
    ArtifactHydrate {
        artifact_key: String,
        target_node_id: String,
    },
    SubtitleExtract {
        file_id: i64,
        source_generation: String,
        /// None prepares every eligible track in the existing one-pass extractor.
        track: Option<u32>,
        pipeline_digest: String,
    },
    SubtitleTranscribe {
        file_id: i64,
        audio_index: i64,
        source_size: i64,
        source_mtime: i64,
        language: String,
        model_sha256: String,
        pipeline_digest: String,
    },
    SubtitleTranscribeManaged {
        file_id: i64,
        audio_index: i64,
        source_size: i64,
        source_mtime: i64,
        language: String,
        model_sha256: String,
        pipeline_digest: String,
        profile: super::background_jobs_transcription::ManagedProfile,
    },
    SubtitleTranslationPrepare {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        operation_id: String,
        operation_epoch: i64,
        profile: super::subtitle_translation::TranslationProfile,
        audio_index: i64,
        spoken_language: String,
        duration_ms: i64,
        target_node_id: String,
    },
    SubtitleTranslationRange {
        file_id: i64,
        recipe: super::subtitle_translation::RangeRecipe,
        target_node_id: String,
        /// Current mutable producer incarnation; never part of immutable recipe IDs.
        /// Empty only when decoding a pre-incarnation legacy job. Such jobs
        /// remain inspectable but cannot pass enqueue/claim/publication guards.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        producer_preparation_job_id: String,
    },
    SubtitleTextTranslate {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        subtitle_index: i64,
        input_sha256: String,
        source_language: String,
        target_language: String,
        engine_sha256: String,
        model_id: String,
        model_sha256: String,
        adapter_contract: String,
        target_node_id: String,
        admin_user_id: i64,
    },
    /// Input must already be materialized. Claimed workers never extract media.
    SubtitleTextTranslateArtifact {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        subtitle_index: i64,
        input_sha256: String,
        source_language: String,
        target_language: String,
        engine_sha256: String,
        model_id: String,
        model_sha256: String,
        adapter_contract: String,
        target_node_id: String,
        admin_user_id: i64,
    },
    SubtitleTextModelOperation {
        action: super::background_jobs_transcription::ModelAction,
        model_id: String,
        catalog_revision: String,
        model_sha256: String,
        adapter_contract: String,
        target_node_id: String,
        target_boot_id: String,
        admin_user_id: i64,
    },
    SubtitleModelOperation {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        translation_profile: Option<super::subtitle_translation::TranslationProfile>,
        action: super::background_jobs_transcription::ModelAction,
        model_id: String,
        catalog_revision: String,
        model_sha256: String,
        adapter_contract: String,
        target_node_id: String,
    },
    LibraryScan {
        library_id: i64,
        generation: String,
    },
    MetadataRefresh {
        library_id: i64,
        generation: String,
    },
    ArtifactVerify {
        artifact_key: String,
        target_node_id: String,
    },
    ArtworkDerivative {
        artifact_key: String,
        spec: super::background_jobs_artwork::ArtworkVariantSpec,
    },
    SemanticEmbedding {
        item_id: i64,
        content_digest: String,
        model_digest: String,
    },
    MediaProbe {
        file_id: i64,
        source_generation: String,
        probe_digest: String,
        source_size: i64,
        source_mtime: i64,
        coordinator: super::background_jobs_probe::ProbeCoordinator,
    },
    DvLevelsScan {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    },
    /// One title's scan at one generation version, fenced to the file
    /// identity it reads.
    Hdr10plusGeneration {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        version: String,
    },
    AudioEquivalenceScan {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    },
    DvTitleScan {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        probe_revision: i64,
        scanner_digest: String,
    },
    /// One title's fit. Its identity (and dedupe key) is the source, the
    /// selected video stream, the helper's refit identity (refit mode and
    /// decoder ABI) and the fit method; `probe_revision` records the
    /// title-scan generation it read and is not part of the identity.
    DvRefit {
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        video_index: i64,
        probe_revision: i64,
        helper_identity: String,
        fit_version: String,
    },
}

impl JobPayload {
    /// Explicit retry may promote a legacy operation after its input was
    /// materialized again. Existing queued/running job identities never change.
    pub fn into_artifact_text(self) -> Self {
        match self {
            Self::SubtitleTextTranslate {
                file_id,
                source_size,
                source_mtime,
                subtitle_index,
                input_sha256,
                source_language,
                target_language,
                engine_sha256,
                model_id,
                model_sha256,
                adapter_contract,
                target_node_id,
                admin_user_id,
            } => Self::SubtitleTextTranslateArtifact {
                file_id,
                source_size,
                source_mtime,
                subtitle_index,
                input_sha256,
                source_language,
                target_language,
                engine_sha256,
                model_id,
                model_sha256,
                adapter_contract,
                target_node_id,
                admin_user_id,
            },
            other => other,
        }
    }

    pub const fn kind(&self) -> JobKind {
        match self {
            Self::EncodedOutputPrepare { .. } => JobKind::EncodedOutputPrepare,
            Self::CopyOutputPrepare { .. } => JobKind::CopyOutputPrepare,
            Self::TranscodePrepare { .. } => JobKind::TranscodePrepare,
            Self::FragmentIndexBuild { .. } => JobKind::FragmentIndexBuild,
            Self::AudioPacketPrepare { .. } => JobKind::AudioPacketPrepare,
            Self::SplitTrueHdPrepare { .. } => JobKind::SplitTrueHdPrepare,
            Self::FragmentIndexPublish { .. } => JobKind::FragmentIndexPublish,
            Self::ArtifactHydrate { .. } => JobKind::ArtifactHydrate,
            Self::SubtitleExtract { .. } => JobKind::SubtitleExtract,
            Self::SubtitleTranscribe { .. } => JobKind::SubtitleTranscribe,
            Self::SubtitleTranscribeManaged { .. } => JobKind::SubtitleTranscribeManaged,
            Self::SubtitleModelOperation { .. } => JobKind::SubtitleModelOperation,
            Self::SubtitleTranslationPrepare { .. } => JobKind::SubtitleTranslationPrepare,
            Self::SubtitleTranslationRange { .. } => JobKind::SubtitleTranslationRange,
            Self::SubtitleTextTranslate { .. } => JobKind::SubtitleTextTranslate,
            Self::SubtitleTextTranslateArtifact { .. } => JobKind::SubtitleTextTranslateArtifact,
            Self::SubtitleTextModelOperation { .. } => JobKind::SubtitleTextModelOperation,
            Self::LibraryScan { .. } => JobKind::LibraryScan,
            Self::MetadataRefresh { .. } => JobKind::MetadataRefresh,
            Self::ArtifactVerify { .. } => JobKind::ArtifactVerify,
            Self::ArtworkDerivative { .. } => JobKind::ArtworkDerivative,
            Self::SemanticEmbedding { .. } => JobKind::SemanticEmbedding,
            Self::MediaProbe { .. } => JobKind::MediaProbe,
            Self::DvLevelsScan { .. } => JobKind::DvLevelsScan,
            Self::Hdr10plusGeneration { .. } => JobKind::Hdr10plusGeneration,
            Self::AudioEquivalenceScan { .. } => JobKind::AudioEquivalenceScan,
            Self::DvTitleScan { .. } => JobKind::DvTitleScan,
            Self::DvRefit { .. } => JobKind::DvRefit,
        }
    }

    pub fn target_node_id(&self) -> Option<&str> {
        match self {
            Self::FragmentIndexPublish { origin_node_id, .. } => Some(origin_node_id),
            Self::EncodedOutputPrepare { intent, .. } => Some(&intent.target_node_id),
            Self::CopyOutputPrepare { intent, .. } => Some(&intent.target_node_id),
            Self::AudioPacketPrepare { target_node_id, .. }
            | Self::SplitTrueHdPrepare { target_node_id, .. }
            | Self::ArtifactHydrate { target_node_id, .. }
            | Self::ArtifactVerify { target_node_id, .. }
            | Self::SubtitleModelOperation { target_node_id, .. }
            | Self::SubtitleTranslationPrepare { target_node_id, .. }
            | Self::SubtitleTranslationRange { target_node_id, .. }
            | Self::SubtitleTextTranslate { target_node_id, .. }
            | Self::SubtitleTextTranslateArtifact { target_node_id, .. }
            | Self::SubtitleTextModelOperation { target_node_id, .. } => Some(target_node_id),
            _ => None,
        }
    }

    pub const fn requires_voter(&self) -> bool {
        matches!(
            self,
            Self::LibraryScan { .. } | Self::MetadataRefresh { .. }
        )
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        let valid = match self {
            Self::EncodedOutputPrepare {
                encoded_output_version,
                file_id,
                source_generation,
                source_size,
                source_object_version,
                policy_generation,
                intent,
                candidate_catalog,
                scratch_bytes,
                reason,
                ..
            } => {
                *encoded_output_version == 1
                    && *file_id > 0
                    && *source_size > 0
                    && identifier(source_generation)
                    && identifier(source_object_version)
                    && identifier(policy_generation)
                    && intent.valid()
                    && candidate_catalog
                        .as_ref()
                        .is_none_or(serde_json::Value::is_object)
                    && *scratch_bytes > 0
                    && matches!(
                        reason.as_str(),
                        "recent_demand" | "next_up" | "recent" | "channel_next"
                    )
            }
            Self::CopyOutputPrepare {
                copy_output_version,
                file_id,
                source_generation,
                source_size,
                source_mtime: _,
                source_object_version,
                policy_generation,
                intent,
                candidate_catalog,
                scratch_bytes,
                reason,
            } => {
                ((*copy_output_version == 1 && intent.normalized_geometry)
                    || (*copy_output_version == 2
                        && !intent.normalized_geometry
                        && intent.profile.is_none()))
                    && *file_id > 0
                    && *source_size > 0
                    && identifier(source_generation)
                    && identifier(source_object_version)
                    && identifier(policy_generation)
                    && *scratch_bytes > 0
                    && intent.valid()
                    && candidate_catalog
                        .as_ref()
                        .is_none_or(serde_json::Value::is_object)
                    && matches!(
                        reason.as_str(),
                        "recent_demand" | "next_up" | "recent" | "channel_next"
                    )
            }
            Self::TranscodePrepare {
                file_id,
                source_generation,
                source_size,
                recipe_key,
                target_height,
                policy_generation,
                requirements,
                reason,
                ..
            } => {
                *file_id > 0
                    && identifier(source_generation)
                    && *source_size >= 0
                    && identifier(recipe_key)
                    && (1..=8_640).contains(target_height)
                    && identifier(policy_generation)
                    && requirements.validate()
                    && matches!(
                        reason.as_str(),
                        "in_progress" | "next_up" | "recent" | "recent_demand" | "channel_next"
                    )
            }
            Self::FragmentIndexBuild {
                file_id,
                source_generation,
                source_size,
                source_sha256,
                cache_key,
                pipeline_digest,
                ..
            } => {
                *file_id > 0
                    && identifier(source_generation)
                    && *source_size >= 0
                    && digest(source_sha256)
                    && digest(cache_key)
                    && digest(pipeline_digest)
            }
            Self::AudioPacketPrepare {
                contract,
                file_id,
                source_size,
                source_object_version,
                demand_key,
                target_node_id,
                ..
            } => {
                *file_id > 0
                    && !contract.is_empty()
                    && contract.len() <= 4096
                    && *source_size > 0
                    && !source_object_version.is_empty()
                    && source_object_version.len() <= 4096
                    && !source_object_version
                        .bytes()
                        .any(|byte| byte.is_ascii_control())
                    && digest(demand_key)
                    && identifier(target_node_id)
            }
            Self::SplitTrueHdPrepare {
                file_id,
                source_size,
                source_object_version,
                demand_key,
                target_node_id,
                ..
            } => {
                *file_id > 0
                    && *source_size > 0
                    && !source_object_version.is_empty()
                    && source_object_version.len() <= 4096
                    && !source_object_version
                        .bytes()
                        .any(|byte| byte.is_ascii_control())
                    && digest(demand_key)
                    && identifier(target_node_id)
            }
            Self::FragmentIndexPublish {
                publication_version,
                source_key,
                catalog_namespace,
                init_contract_sha256,
                expected_head_epoch,
                file_id,
                source_size,
                origin_node_id,
                object_version,
                coordinator_request_id,
                coordinator_fence,
                requested_generation,
                contract_version,
                output_contract_sha256,
                source_sha256,
                blob_sha256,
                bytes,
                cache_key,
                producer_engine_sha256,
                ..
            } => {
                *publication_version == 3
                    && digest(source_key)
                    && !catalog_namespace.trim().is_empty()
                    && catalog_namespace.len() <= 256
                    && digest(init_contract_sha256)
                    && *expected_head_epoch >= 0
                    && *file_id > 0
                    && *source_size >= 0
                    && identifier(origin_node_id)
                    && !object_version.is_empty()
                    && object_version.len() <= 4096
                    && super::fragment_index_cluster::analysis_request_id_is_valid(
                        coordinator_request_id,
                    )
                    && *coordinator_fence > 0
                    && !requested_generation.is_empty()
                    && requested_generation.len() <= 128
                    && *contract_version == super::fragment_index_cluster::FRAGMENT_INDEX_CONTRACT
                    && digest(output_contract_sha256)
                    && digest(source_sha256)
                    && digest(blob_sha256)
                    && digest(cache_key)
                    && digest(producer_engine_sha256)
                    && (1..=super::fragment_index_cluster::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES
                        as i64)
                        .contains(bytes)
            }
            Self::SubtitleExtract {
                file_id,
                source_generation,
                pipeline_digest,
                ..
            } => *file_id > 0 && identifier(source_generation) && digest(pipeline_digest),
            Self::SubtitleTranscribe {
                file_id,
                audio_index,
                source_size,
                language,
                model_sha256,
                pipeline_digest,
                ..
            } => {
                *file_id > 0
                    && *source_size > 0
                    && *audio_index >= 0
                    && super::background_jobs_transcription::valid_language(language)
                    && digest(model_sha256)
                    && digest(pipeline_digest)
            }
            Self::SubtitleTranscribeManaged {
                file_id,
                audio_index,
                source_size,
                language,
                model_sha256,
                pipeline_digest,
                profile,
                ..
            } => {
                *file_id > 0
                    && *source_size > 0
                    && *audio_index >= 0
                    && super::background_jobs_transcription::whisper_language(language)
                    && digest(model_sha256)
                    && digest(pipeline_digest)
                    && profile.validate()
            }
            Self::SubtitleTranslationPrepare {
                file_id,
                source_size,
                operation_id,
                operation_epoch,
                profile,
                audio_index,
                spoken_language,
                duration_ms,
                target_node_id,
                ..
            } => {
                *file_id > 0
                    && *source_size > 0
                    && uuid::Uuid::parse_str(operation_id).is_ok()
                    && *operation_epoch > 0
                    && profile.validate().is_ok()
                    && (0..=255).contains(audio_index)
                    && (super::background_jobs_transcription::whisper_language(spoken_language)
                        || (spoken_language == "auto" && profile.task.is_translation()))
                    && (1..=super::subtitle_translation::MAX_TRANSLATION_DURATION_MS)
                        .contains(duration_ms)
                    && identifier(target_node_id)
            }
            Self::SubtitleTranslationRange {
                file_id,
                recipe,
                target_node_id,
                producer_preparation_job_id,
            } => {
                *file_id == recipe.source.file_id
                    && (0..=255).contains(&recipe.audio_index)
                    && recipe.validate().is_ok()
                    && identifier(target_node_id)
                    && (producer_preparation_job_id.is_empty()
                        || uuid::Uuid::parse_str(producer_preparation_job_id).is_ok())
            }
            Self::SubtitleTextTranslate {
                file_id,
                source_size,
                subtitle_index,
                input_sha256,
                source_language,
                target_language,
                engine_sha256,
                model_id,
                model_sha256,
                adapter_contract,
                target_node_id,
                admin_user_id,
                ..
            }
            | Self::SubtitleTextTranslateArtifact {
                file_id,
                source_size,
                subtitle_index,
                input_sha256,
                source_language,
                target_language,
                engine_sha256,
                model_id,
                model_sha256,
                adapter_contract,
                target_node_id,
                admin_user_id,
                ..
            } => {
                *file_id > 0
                    && *source_size > 0
                    && (0..=1023).contains(subtitle_index)
                    && digest(input_sha256)
                    && digest(engine_sha256)
                    && super::background_jobs_transcription::valid_language(source_language)
                    && !matches!(source_language.as_str(), "en" | "und")
                    && target_language == "en"
                    && model_id == "opus-mt-mul-en"
                    && digest(model_sha256)
                    && adapter_contract == "candle-marian-0.11-v1"
                    && identifier(target_node_id)
                    && *admin_user_id >= 0
            }
            Self::SubtitleTextModelOperation {
                action,
                model_id,
                catalog_revision,
                model_sha256,
                adapter_contract,
                target_node_id,
                target_boot_id,
                admin_user_id,
            } => {
                matches!(
                    action,
                    super::background_jobs_transcription::ModelAction::Install
                        | super::background_jobs_transcription::ModelAction::Verify
                ) && model_id == "opus-mt-mul-en"
                    && identifier(catalog_revision)
                    && digest(model_sha256)
                    && adapter_contract == "candle-marian-0.11-v1"
                    && identifier(target_node_id)
                    && uuid::Uuid::parse_str(target_boot_id).is_ok()
                    // 0 is the node's own self-install (no requesting admin).
                    && *admin_user_id >= 0
            }
            Self::SubtitleModelOperation {
                action,
                translation_profile,
                model_id,
                catalog_revision,
                model_sha256,
                adapter_contract,
                target_node_id,
                ..
            } => {
                (if action.is_translation() {
                    translation_profile.as_ref().is_some_and(|p| {
                        p.validate().is_ok()
                            && p.model_id == *model_id
                            && p.model_sha256 == *model_sha256
                    })
                } else {
                    translation_profile.is_none()
                }) && identifier(model_id)
                    && identifier(catalog_revision)
                    && digest(model_sha256)
                    && identifier(adapter_contract)
                    && identifier(target_node_id)
            }
            Self::DvLevelsScan {
                file_id,
                source_size,
                ..
            }
            | Self::AudioEquivalenceScan {
                file_id,
                source_size,
                ..
            } => *file_id > 0 && *source_size >= 0,
            Self::Hdr10plusGeneration {
                file_id,
                source_size,
                source_mtime,
                version,
            } => {
                *file_id > 0
                    && *source_size >= 0
                    && *source_mtime >= 0
                    && identifier(version)
                    && version.len() <= 64
            }
            Self::DvTitleScan {
                file_id,
                source_size,
                source_mtime,
                probe_revision,
                scanner_digest,
            } => {
                *file_id > 0
                    && *source_size >= 0
                    && *source_mtime >= 0
                    && *probe_revision > 0
                    && digest(scanner_digest)
            }
            Self::DvRefit {
                file_id,
                source_size,
                source_mtime,
                video_index,
                probe_revision,
                helper_identity,
                fit_version,
            } => {
                *file_id > 0
                    && *source_size >= 0
                    && *source_mtime >= 0
                    && (0..=255).contains(video_index)
                    && *probe_revision > 0
                    && digest(helper_identity)
                    && super::dv_refit_jobs::valid_fit_version(fit_version)
            }
            Self::MediaProbe {
                file_id,
                source_generation,
                probe_digest,
                source_size,
                source_mtime,
                coordinator,
            } => {
                *file_id > 0
                    && *source_size >= 0
                    && digest(probe_digest)
                    && coordinator.validate()
                    && *source_generation
                        == super::background_jobs_probe::generation(
                            *file_id,
                            *source_size,
                            *source_mtime,
                            coordinator,
                            probe_digest,
                        )
            }
            Self::ArtifactHydrate {
                artifact_key,
                target_node_id,
            }
            | Self::ArtifactVerify {
                artifact_key,
                target_node_id,
            } => identifier(artifact_key) && identifier(target_node_id),
            Self::LibraryScan {
                library_id,
                generation,
            }
            | Self::MetadataRefresh {
                library_id,
                generation,
            } => *library_id > 0 && identifier(generation),
            Self::ArtworkDerivative { artifact_key, spec } => {
                spec.validate().is_ok() && *artifact_key == spec.artifact_key()
            }
            Self::SemanticEmbedding {
                item_id,
                content_digest,
                model_digest,
            } => *item_id > 0 && digest(content_digest) && digest(model_digest),
        };
        if !valid || encode(self)?.len() > MAX_PAYLOAD_BYTES {
            return Err(invalid("invalid background job payload"));
        }
        Ok(())
    }
}

pub(super) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn invalid(message: &str) -> StoreError {
    StoreError::Task(message.to_owned())
}

pub(super) fn encode(value: &impl Serialize) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|error| invalid(&format!("background job JSON: {error}")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}

#[cfg(test)]
mod fragment_publish_payload_tests {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::json!({
            "kind":"fragment_index_publish", "publication_version":3,
            "source_key":"1".repeat(64),"catalog_namespace":"catalogue",
            "init_contract_sha256":"2".repeat(64),"expected_head_epoch":0,
            "file_id":1,"source_size":100,"source_mtime":-1,
            "origin_node_id":"source-one","object_version":"held-object:one",
            "coordinator_request_id":"opaque / request\u{0000}é","coordinator_fence":7,
            "requested_generation":"generation-one",
            "contract_version":super::super::fragment_index_cluster::FRAGMENT_INDEX_CONTRACT,
            "output_contract_sha256":"a".repeat(64),"source_sha256":"b".repeat(64),
            "blob_sha256":"c".repeat(64),"bytes":super::super::fragment_index_cluster::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES,
            "cache_key":"d".repeat(64),"producer_engine_sha256":"e".repeat(64),
        })
    }

    #[test]
    fn publisher_payload_is_closed_bounded_and_pinned_to_its_observation_owner() {
        let value = fixture();
        let payload: JobPayload =
            serde_json::from_value(value.clone()).expect("typed publisher payload");
        payload
            .validate()
            .expect("bounded metadata-only publication");
        assert_eq!(payload.kind(), JobKind::FragmentIndexPublish);
        assert_eq!(payload.target_node_id(), Some("source-one"));
        assert!(payload.kind().permits_artifact_execution());
        let mut unknown = value;
        unknown["source_path"] = "/not-a-payload-capability".into();
        assert!(serde_json::from_value::<JobPayload>(unknown).is_err());
        let mut legacy_id = fixture();
        legacy_id["coordinator_request_id"] = "x".repeat(128).into();
        serde_json::from_value::<JobPayload>(legacy_id)
            .expect("legacy repair ID")
            .validate()
            .expect("persisted opaque analysis ID contract");
        for (field, invalid) in [
            ("publication_version", serde_json::json!(2)),
            ("contract_version", serde_json::json!(0)),
            ("file_id", serde_json::json!(0)),
            ("source_size", serde_json::json!(-1)),
            ("origin_node_id", serde_json::json!("node / invalid")),
            ("object_version", serde_json::json!("x".repeat(4097))),
            ("coordinator_request_id", serde_json::json!("")),
            ("coordinator_request_id", serde_json::json!("é".repeat(65))),
            ("coordinator_fence", serde_json::json!(0)),
            ("requested_generation", serde_json::json!("x".repeat(129))),
            ("output_contract_sha256", serde_json::json!("a".repeat(63))),
            ("source_sha256", serde_json::json!("")),
            ("blob_sha256", serde_json::json!("g".repeat(64))),
            ("cache_key", serde_json::json!("D".repeat(64))),
            ("producer_engine_sha256", serde_json::json!("e".repeat(65))),
            ("bytes", serde_json::json!(0)),
            (
                "bytes",
                serde_json::json!(
                    super::super::fragment_index_cluster::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES + 1
                ),
            ),
        ] {
            let mut bad = fixture();
            bad[field] = invalid;
            assert!(
                serde_json::from_value::<JobPayload>(bad)
                    .expect("known payload shape")
                    .validate()
                    .is_err(),
                "field {field}"
            );
        }
    }
}

/// Ownership revision deliberately excludes scheduling and waiter edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobToken {
    pub job_id: String,
    pub node_id: String,
    pub boot_id: String,
    pub claim_id: String,
    pub fence: i64,
    pub revision: i64,
    pub lease_expires_ms: i64,
}

impl JobToken {
    /// A renewal may advance the revision and lease expiry while retaining
    /// the original durable claim. This compares only that claim identity;
    /// it is a negative binding check, not evidence of a live native owner.
    pub fn same_claim_as(&self, other: &Self) -> bool {
        self.job_id == other.job_id
            && self.node_id == other.node_id
            && self.boot_id == other.boot_id
            && self.claim_id == other.claim_id
            && self.fence == other.fence
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        if uuid::Uuid::parse_str(&self.job_id).is_err()
            || !identifier(&self.node_id)
            || uuid::Uuid::parse_str(&self.boot_id).is_err()
            || uuid::Uuid::parse_str(&self.claim_id).is_err()
            || self.fence <= 0
            || self.revision <= 0
            || self.lease_expires_ms <= 0
        {
            return Err(invalid("invalid background job ownership token"));
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn renewed_background_token_keeps_only_its_original_claim_identity() {
    let original = JobToken {
        job_id: uuid::Uuid::new_v4().to_string(),
        node_id: "media1".into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        fence: 7,
        revision: 3,
        lease_expires_ms: 1_000,
    };
    let mut renewed = original.clone();
    renewed.revision += 1;
    renewed.lease_expires_ms += 1_000;
    assert!(renewed.same_claim_as(&original));
    let mut foreign = renewed.clone();
    foreign.job_id = uuid::Uuid::new_v4().to_string();
    assert!(!foreign.same_claim_as(&original));
    foreign = renewed.clone();
    foreign.node_id = "media2".into();
    assert!(!foreign.same_claim_as(&original));
    foreign = renewed.clone();
    foreign.boot_id = uuid::Uuid::new_v4().to_string();
    assert!(!foreign.same_claim_as(&original));
    foreign = renewed.clone();
    foreign.claim_id = uuid::Uuid::new_v4().to_string();
    assert!(!foreign.same_claim_as(&original));
    foreign = renewed;
    foreign.fence += 1;
    assert!(!foreign.same_claim_as(&original));
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundJob {
    pub id: String,
    pub payload_version: i64,
    /// Preserve future payloads for listing and cancellation. Only
    /// `supported_payload` grants typed execution access to this binary.
    pub payload: serde_json::Value,
    pub dedupe_key: String,
    pub priority: u8,
    pub state: JobState,
    pub token: Option<JobToken>,
    pub fence: i64,
    pub revision: i64,
    pub failed_attempts: i64,
    pub attempt_limit: i64,
    pub retry_deadline_ms: i64,
    pub attempt_errors: String,
    pub index_diagnostic_json: String,
    /// Compacted resolved attempt counts; the latest detailed attempts remain.
    pub yield_count: i64,
    pub abandoned_count: i64,
    pub not_before_ms: i64,
    pub checkpoint: Option<serde_json::Value>,
    pub result_ref: Option<String>,
    pub last_error_code: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl BackgroundJob {
    pub fn supported_payload(&self) -> Result<JobPayload, StoreError> {
        if self.payload_version != 1 {
            return Err(invalid("unsupported background payload version"));
        }
        let payload: JobPayload = serde_json::from_value(self.payload.clone())
            .map_err(|error| invalid(&format!("unsupported background payload: {error}")))?;
        payload.validate()?;
        Ok(payload)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRequest {
    pub scope: String,
    pub request_id: String,
    pub request_digest: String,
    pub consumer_kind: String,
    pub consumer_ref: String,
    /// Delivery obligation, independent of the node that builds an artifact.
    pub target_node_id: Option<String>,
    pub deadline_ms: Option<i64>,
    /// Domain histories retain this compact identity until they release it.
    #[serde(default)]
    pub retain_identity: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueJob {
    pub id: String,
    pub payload: JobPayload,
    pub dedupe_key: String,
    pub priority: u8,
    pub not_before_ms: i64,
    pub now_ms: i64,
    pub request: JobRequest,
}

impl EnqueueJob {
    pub fn validate(&self) -> Result<(), StoreError> {
        self.payload.validate()?;
        if uuid::Uuid::parse_str(&self.id).is_err()
            || !identifier(&self.dedupe_key)
            || self.priority > 3
            || !identifier(&self.request.scope)
            || !identifier(&self.request.request_id)
            || !digest(&self.request.request_digest)
            || !identifier(&self.request.consumer_kind)
            || !identifier(&self.request.consumer_ref)
            || self
                .request
                .target_node_id
                .as_deref()
                .is_some_and(|node| !identifier(node))
            || self.now_ms < 0
            || self.not_before_ms < 0
            || self.now_ms.checked_add(REQUEST_RETENTION_MS).is_none()
            || self
                .request
                .deadline_ms
                .is_some_and(|deadline| deadline <= self.now_ms)
        {
            return Err(invalid("invalid background job enqueue request"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EnqueueOutcome {
    Accepted {
        job_id: String,
        receipt_expires_ms: i64,
    },
    Existing {
        job_id: String,
        receipt_expires_ms: i64,
        cancelled: bool,
    },
    Conflict,
    JobCancelling {
        retry_after_ms: i64,
    },
    QueueFull,
    UserQuota,
    ProducerFenced,
    NoDemand,
    SourceChanged,
    RequestFenced,
    DomainTerminal,
    /// The job's group, or all background work, is draining: new work is
    /// declined while queued and running work continues. A viewer's request
    /// is never declined.
    GroupDraining,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimJob {
    pub job_id: String,
    pub expected_revision: i64,
    pub node_id: String,
    pub boot_id: String,
    pub claim_id: String,
    pub kind: JobKind,
    pub payload_version: i64,
    pub now_ms: i64,
    /// Original dispatch time; retries retain this and the claim identity.
    pub dispatched_at_ms: i64,
}

impl ClaimJob {
    pub fn validate(&self) -> Result<(), StoreError> {
        if uuid::Uuid::parse_str(&self.job_id).is_err()
            || !identifier(&self.node_id)
            || uuid::Uuid::parse_str(&self.boot_id).is_err()
            || uuid::Uuid::parse_str(&self.claim_id).is_err()
            || self.expected_revision < 0
            || self.payload_version <= 0
            || self.dispatched_at_ms < 0
            || self.now_ms < self.dispatched_at_ms
            || self.now_ms.saturating_sub(self.dispatched_at_ms) >= CLAIM_RESOLUTION_WINDOW_MS
            || self.now_ms.checked_add(JOB_LEASE_MS).is_none()
        {
            return Err(invalid("invalid or expired background job claim request"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ClaimOutcome {
    Claimed { job: Box<BackgroundJob> },
    Contended,
    ResourceUnavailable,
    Unsupported,
    Cancelled,
    ExpiredOrPruned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveClaim {
    pub job_id: String,
    pub node_id: String,
    pub boot_id: String,
    pub claim_id: String,
    /// Required for renewal resolution; absent only for a lost initial reply.
    pub fence: Option<i64>,
    pub dispatched_at_ms: i64,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ClaimResolution {
    Running {
        token: JobToken,
    },
    CancelRequested {
        cleanup_token: JobToken,
    },
    Settled {
        state: JobState,
        result_ref: Option<String>,
    },
    LostOwnership,
    ExpiredOrPruned,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobQuery {
    /// Current/previous assignment or explicit execution destination. Shared
    /// unassigned jobs are not attributed to every eligible worker.
    #[serde(default)]
    pub node_id: Option<String>,
    pub state: Option<JobState>,
    pub kind: Option<JobKind>,
    pub after_id: Option<String>,
    pub limit: usize,
}

/// Queue preference for exact enhancement jobs. The job and waiter priority
/// continues to govern running work and is independent of this request.
pub(crate) const ENHANCEMENT_ADMIN_PRIORITY_SCHEMA: &str =
    "CREATE TABLE background_job_admin_priorities (
    job_id TEXT PRIMARY KEY REFERENCES background_jobs(id) ON DELETE CASCADE
) STRICT";

pub(crate) const ENHANCEMENT_ADMIN_PRIORITY_CATALOG: &str =
    "SELECT name,sql FROM sqlite_master WHERE name='background_job_admin_priorities' AND sql IS NOT NULL";

/// [`BackgroundJobStore::front_background_job`]'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontOutcome {
    /// At the front now (or already was).
    Fronted,
    /// Not queued with a pending interest: nothing to move.
    NotQueued,
    /// A replicated store has not installed the priority table yet.
    Unavailable,
}

/// Puts a queued job with a live interest at the administrator's front,
/// optionally only for the listed kinds; returns a row when it did.
const FRONT_JOB_SQL: &str = r#"INSERT INTO background_job_admin_priorities(job_id)
   SELECT j.id FROM background_jobs j WHERE j.id=json_extract($1,'$.id')
     AND (json_extract($1,'$.kinds') IS NULL OR j.kind IN (SELECT value FROM json_each($1,'$.kinds')))
     AND j.payload_version=1 AND j.state='queued'
     AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=j.id
       AND w.state='pending' AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract($1,'$.now_ms')))
   ON CONFLICT(job_id) DO NOTHING RETURNING 'true' AS result_json"#;

/// Pins a queued job to one node, or clears its pin (`node_id` null);
/// returns a row when it did. A job whose payload names its own node keeps
/// it, and a node that has left the cluster is never pinned to.
const PIN_JOB_SQL: &str = r#"UPDATE background_jobs SET target_node_id = json_extract($1, '$.node_id'),
    revision = revision + 1, updated_at_ms = json_extract($1, '$.now_ms')
  WHERE id = json_extract($1, '$.id') AND state = 'queued' AND revision < 9223372036854775807
    AND json_extract(payload_json, '$.target_node_id') IS NULL
    AND (json_extract($1, '$.node_id') IS NULL OR NOT EXISTS (SELECT 1 FROM settings
      WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id')))
  RETURNING 'true' AS result_json"#;

/// Whether `background_jobs` waits, queued, for a node whose removal is final.
/// The settings fence is not enough: it is written when a removal begins, and
/// a removal can still be refused and rolled back. An offline download's
/// placement is not an administrator's pin; the download's own settlement
/// moves or ends it.
#[cfg(feature = "hiqlite-store")]
macro_rules! waits_for_departed_node_sql {
    () => {
        "EXISTS (SELECT 1 FROM cluster_nodes WHERE removed_at IS NOT NULL)
    AND state = 'queued' AND target_node_id IS NOT NULL AND revision < 9223372036854775807
    AND target_node_id IN (SELECT node_id FROM cluster_nodes WHERE removed_at IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters waiter
      WHERE waiter.job_id = background_jobs.id AND waiter.state = 'pending'
        AND waiter.consumer_kind = 'offline_preparation')"
    };
}

/// The node a job's payload names; an output preparation names it in its
/// intent. NULL for a job any node can run.
#[cfg(feature = "hiqlite-store")]
macro_rules! payload_node_sql {
    () => {
        "COALESCE(json_extract(payload_json, '$.target_node_id'),
        json_extract(payload_json, '$.intent.target_node_id'))"
    };
}

#[cfg(feature = "hiqlite-store")]
const DEPARTED_NODE_JOBS_OWED_SQL: &str = concat!(
    "SELECT 'true' AS result_json FROM background_jobs WHERE ",
    waits_for_departed_node_sql!(),
    " AND created_at_ms <= json_extract($1, '$.now_ms') LIMIT 1"
);

#[cfg(feature = "hiqlite-store")]
const SETTLE_DEPARTED_NODE_JOBS_SQL: &str = concat!(
    "UPDATE background_jobs SET
    state = CASE WHEN ",
    payload_node_sql!(),
    " IS NULL THEN state ELSE 'cancelled' END,
    last_error_code = CASE WHEN ",
    payload_node_sql!(),
    " IS NULL THEN last_error_code ELSE 'node_removed' END,
    target_node_id = CASE WHEN ",
    payload_node_sql!(),
    " IS NULL THEN NULL ELSE target_node_id END,
    revision = revision + 1,
    updated_at_ms = MAX(updated_at_ms, json_extract($1, '$.now_ms'))
  WHERE id IN (SELECT id FROM background_jobs WHERE ",
    waits_for_departed_node_sql!(),
    " ORDER BY created_at_ms, id LIMIT 128)
  RETURNING 'true' AS result_json"
);

/// Settles queued jobs that wait for a node membership has removed; returns
/// how many. A job whose payload names that node makes something only it could
/// use, so it is cancelled; one an administrator only pinned there loses the
/// pin and runs anywhere. The store must hold the membership tables.
#[cfg(feature = "hiqlite-store")]
pub(super) async fn settle_jobs_of_departed_nodes<T: QueueSql>(
    store: &T,
    now_ms: i64,
) -> Result<usize, StoreError> {
    let request = encode(&serde_json::json!({ "now_ms": now_ms }))?;
    // Asked first, so a pass with nothing to settle replicates nothing. It
    // must use `$1`, which is always bound. A replica that lags leaves the job to the next pass.
    if store
        .queue_sql(
            DEPARTED_NODE_JOBS_OWED_SQL.to_owned(),
            request.clone(),
            false,
            false,
        )
        .await?
        .is_empty()
    {
        return Ok(0);
    }
    Ok(store
        .queue_sql(
            SETTLE_DEPARTED_NODE_JOBS_SQL.to_owned(),
            request,
            true,
            true,
        )
        .await?
        .len())
}

/// Per-node job counts for the overview: running by owner, queued only where
/// the job is pinned or targeted to the node.
const NODE_JOB_COUNTS_SQL: &str = r#"SELECT json_object('node_id', node_id,
    'running', SUM(running), 'queued_pinned', SUM(queued)) AS result_json
  FROM (SELECT owner_node_id AS node_id, 1 AS running, 0 AS queued FROM background_jobs
      WHERE state = 'running' AND owner_node_id IS NOT NULL
    UNION ALL
    SELECT COALESCE(target_node_id, json_extract(payload_json, '$.target_node_id')), 0, 1
      FROM background_jobs WHERE state = 'queued'
        AND COALESCE(target_node_id, json_extract(payload_json, '$.target_node_id')) IS NOT NULL)
  GROUP BY node_id ORDER BY node_id LIMIT json_extract($1, '$.node_limit')"#;

/// How long a pinned retry's new job is held unclaimable while its pin is
/// written. The pin releases it at once; the bound only matters if the pin
/// never lands, and then the job runs unpinned instead of stranding.
const PINNED_RETRY_HOLD_MS: i64 = 60_000;

/// Pins and releases the job a pinned retry's enqueue just created: `id` is
/// that enqueue's own job id, and the retry's waiter (`scope`, `request_id`)
/// must be attached to it. Clears the admission hold on job and waiter.
const PIN_ENQUEUED_JOB_SQL: &str = r#"UPDATE background_jobs SET target_node_id = json_extract($1, '$.node_id'),
    not_before_ms = json_extract($1, '$.now_ms'),
    revision = revision + 1, updated_at_ms = json_extract($1, '$.now_ms')
  WHERE id = json_extract($1, '$.id')
    AND id = (SELECT job_id FROM background_job_waiters
      WHERE request_scope = json_extract($1, '$.scope') AND request_id = json_extract($1, '$.request_id'))
    AND state = 'queued' AND target_node_id IS NULL AND revision < 9223372036854775807
  RETURNING 'true' AS result_json"#;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PrioritizedEnhancementJob {
    pub id: String,
    pub file_id: i64,
    pub kind: JobKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobPage {
    pub jobs: Vec<BackgroundJob>,
    pub next_after_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateCursor {
    /// Keep ordering inputs fixed across this bounded keyset walk.
    pub selected_at_ms: i64,
    /// The last job was at the administrator's front (rank 7).
    #[serde(default)]
    pub front: bool,
    pub fairness_floor: u8,
    pub scope_last_claim_ms: i64,
    pub priority: u8,
    pub created_at_ms: i64,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateQuery {
    pub node_id: String,
    pub kinds: Vec<JobKind>,
    pub after: Option<CandidateCursor>,
    pub now_ms: i64,
    pub limit: usize,
    /// List only jobs the claim statement would admit now, as this process's
    /// applied replica sees them (docs/cluster/CLAIM-LOCAL-VERDICT-BUILD.md
    /// §3.1). Only for a claim pass whose refused claim has no side effect:
    /// a listing that advertises turns, records waits or counts must see the
    /// blocked jobs too. Ignored without a replica (SQLite lists everything).
    #[serde(default)]
    pub admissible_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidatePage {
    pub jobs: Vec<BackgroundJob>,
    pub next: Option<CandidateCursor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenewJobs {
    pub tokens: Vec<JobToken>,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RenewOutcome {
    Renewed { token: JobToken },
    LostOwnership { job_id: String },
}

/// Execution outcomes that do not publish an artifact. Publication is a
/// domain transaction, and is deliberately not an arbitrary result string.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum JobSettlement {
    Yield {
        /// Bounded operator reason; absent on commands from older workers.
        #[serde(default)]
        error_code: Option<String>,
        checkpoint: Option<serde_json::Value>,
        not_before_ms: i64,
    },
    Retry {
        error_code: String,
        not_before_ms: i64,
    },
    Fail {
        error_code: String,
    },
    Stop {
        error_code: String,
    },
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettleJob {
    pub token: JobToken,
    pub settlement: JobSettlement,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelJob {
    pub job_id: String,
    pub now_ms: i64,
}

/// See [`BackgroundJobStore::refresh_output_job_catalog`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshOutputJobCatalog {
    pub job_id: String,
    pub dedupe_key: String,
    pub payload: JobPayload,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelWaiter {
    pub scope: String,
    pub request_id: String,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelWaiterOutcome {
    pub job_id: String,
    pub cancelled: bool,
}

/// A server-owned playback identity joined to one exact fragment-analysis
/// generation. A retry of the same playback key renews the same waiter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisViewerInterest {
    pub analysis_request_id: String,
    pub requested_generation: String,
    pub pipeline_version: String,
    pub video_identity: String,
    pub target_node_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub now_ms: i64,
}

impl AnalysisViewerInterest {
    pub fn consumer_id(&self) -> String {
        crate::segplan::argv_fingerprint(&[
            "playback-analysis-v1".to_owned(),
            match &self.principal {
                crate::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
                    user_id.to_string()
                }
                principal => principal.owner_key(),
            },
            self.playback_id.clone(),
            self.analysis_request_id.clone(),
        ])
    }
}

/// Viewer ownership of an already attested, exact fragment computation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactViewerInterest {
    pub cache_key: String,
    pub file_id: i64,
    pub target_node_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub now_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisPreparationObservation {
    pub has_live_viewer: bool,
    pub shared_io_eligible: bool,
    /// Another node is reading this film in full, or keeps it between two
    /// turns at it, and this queued request will reuse its digest. Not meaningful once the request runs.
    pub film_being_read: bool,
    pub artifact_job_id: Option<String>,
    pub artifact_state: Option<String>,
    pub hydration_job_id: Option<String>,
    pub hydration_state: Option<String>,
    pub local_available: bool,
}

impl ArtifactViewerInterest {
    pub fn consumer_id(&self) -> String {
        crate::segplan::argv_fingerprint(&[
            "playback-artifact-v1".to_owned(),
            match &self.principal {
                crate::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
                    user_id.to_string()
                }
                principal => principal.owner_key(),
            },
            self.playback_id.clone(),
            self.cache_key.clone(),
            self.target_node_id.clone(),
        ])
    }
}

const JOIN_ANALYSIS_VIEWER_SQL: &str = r#"
INSERT INTO background_job_viewers_commands (id, operation, request_json, result_json)
SELECT json_extract($1, '$.command_id'), 'join_analysis_viewer', $1,
  json_object('joined', json('true'))
WHERE EXISTS (SELECT 1 FROM analysis_requests request JOIN files file
    ON file.id = request.file_id AND file.size = request.source_size
    AND file.mtime = request.source_mtime
  WHERE request.request_id = json_extract($1, '$.analysis_request_id')
    AND request.component = 'fragment_index'
    AND request.pipeline_version = json_extract($1, '$.pipeline_version')
    AND request.video_identity = json_extract($1, '$.video_identity')
    AND request.requested_generation = json_extract($1, '$.requested_generation')
    AND request.target_node_id = json_extract($1, '$.target_node_id')
    AND request.state IN ('queued','running','submitted')
    AND (request.state != 'submitted' OR EXISTS (
        SELECT 1 FROM background_job_waiters
        WHERE request_scope = 'analysis' AND request_id = request.request_id))
    -- Existing playback identities may renew even when the global queue is
    -- full. New identities share the same bound as ordinary enqueue.
    AND (EXISTS (SELECT 1 FROM background_job_waiters
          WHERE request_scope = 'playback-analysis'
            AND request_id = json_extract($1, '$.consumer_id'))
      OR (SELECT COUNT(*) FROM background_job_waiters) < 16384))
RETURNING result_json
"#;

const JOIN_ARTIFACT_VIEWER_SQL: &str = r#"
INSERT INTO background_job_viewers_commands (id, operation, request_json, result_json)
SELECT json_extract($1, '$.command_id'), 'join_artifact_viewer', $1,
  json_object('joined', json('true'))
WHERE EXISTS (SELECT 1 FROM background_jobs job
  JOIN background_job_waiters target ON target.job_id = job.id
    AND target.target_node_id = json_extract($1, '$.target_node_id')
    AND target.state IN ('pending','awaiting_hydration')
  WHERE job.kind = 'fragment_index_build'
    AND job.dedupe_key = 'fragment:' || json_extract($1, '$.cache_key')
    AND json_extract(job.payload_json, '$.file_id') = json_extract($1, '$.file_id')
    AND job.state IN ('queued','running')
    AND (EXISTS (SELECT 1 FROM background_job_waiters existing
        WHERE existing.request_scope = 'playback-artifact'
          AND existing.request_id = json_extract($1, '$.consumer_id'))
      OR (SELECT COUNT(*) FROM background_job_waiters) < 16384))
RETURNING result_json
"#;

const REFRESH_ANALYSIS_VIEWERS_NEEDED: &str = r#"
SELECT json_object('needed', 1) AS result_json
WHERE EXISTS (SELECT 1 FROM background_job_waiters waiter
    JOIN media_sessions session ON session.user_id = json_extract(waiter.consumer_ref, '$.user_id')
      AND session.playback_id = json_extract(waiter.consumer_ref, '$.playback_id')
      AND json_extract(session.recipe_json, '$.request.file_id') = json_extract(waiter.consumer_ref, '$.file_id')
    JOIN media_playback_pointers pointer ON pointer.user_id = session.user_id
      AND pointer.playback_id = session.playback_id
      AND pointer.current_incarnation_id = session.incarnation_id
    WHERE waiter.request_scope IN ('playback-analysis','playback-artifact')
      AND waiter.state IN ('pending','awaiting_hydration')
      AND waiter.updated_at_ms <= json_extract($1, '$.now_ms') - 30000
      AND waiter.deadline_ms > json_extract($1, '$.now_ms')
      AND session.state = 'active' AND session.lease_expires_at_ms > json_extract($1, '$.now_ms'))
"#;

// The Source ownership rebuild swaps the legacy refresh trigger along with
// its session tables. Keep this command on that route for mixed-version voters.
const REFRESH_ANALYSIS_VIEWERS_SQL: &str = r#"
INSERT INTO background_job_commands (id, operation, request_json, result_json)
VALUES (json_extract($1, '$.command_id'), 'refresh_analysis_viewers', $1, '{}')
RETURNING result_json
"#;

/// The same source on multiple storage-serving nodes owns a separate
/// derived soundtrack cache on each node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundtrackProof {
    TrueHd,
    Packets,
}
impl SoundtrackProof {
    fn kind(self) -> JobKind {
        match self {
            Self::TrueHd => JobKind::SplitTrueHdPrepare,
            Self::Packets => JobKind::AudioPacketPrepare,
        }
    }
    pub fn key(self, demand: &str, node: &str) -> String {
        let prefix = match self {
            Self::TrueHd => "split-truehd",
            Self::Packets => "audio-packets",
        };
        use sha2::{Digest, Sha256};
        format!(
            "{prefix}:{}",
            hex::encode(Sha256::digest(format!("{demand}:{node}")))
        )
    }
    fn tag(self) -> &'static str {
        match self {
            Self::TrueHd => "thd1",
            Self::Packets => "pkt1",
        }
    }
}
pub fn split_truehd_job_key(demand: &str, node: &str) -> String {
    SoundtrackProof::TrueHd.key(demand, node)
}

/// No generic public enqueue endpoint is implied by this internal boundary.
/// Domain producers authorize the request before attaching a waiter.
#[async_trait]
pub trait BackgroundJobStore: Send + Sync {
    async fn latest_soundtrack_job(
        &self,
        proof: SoundtrackProof,
        demand_key: &str,
        node: &str,
    ) -> Result<Option<BackgroundJob>, StoreError>;

    /// Commit a sealed local soundtrack only under its exact source-owning job claim.
    async fn publish_soundtrack(
        &self,
        proof: SoundtrackProof,
        token: &JobToken,
        source_object_version: &str,
        demand_key: &str,
        manifest_sha256: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    /// Select a missing finish core or reconcile a failed one before the next pass.
    async fn next_translation_finish_core(
        &self,
        operation_id: &str,
        epoch: i64,
        now_ms: i64,
    ) -> Result<Option<(i64, i64)>, StoreError>;
    async fn maintain_translation_cache(&self, now_ms: i64) -> Result<(), StoreError>;
    /// Non-terminal AI subtitle work one user is waiting on, across
    /// progressive operations and text translation jobs.
    async fn ai_subtitle_active_work(
        &self,
        user_id: i64,
        joining: Option<super::ai_subtitles::JoiningWork<'_>>,
        now_ms: i64,
    ) -> Result<i64, StoreError>;
    async fn ai_subtitle_intent(
        &self,
        user_id: i64,
        now_ms: i64,
        access: super::ai_subtitles::IntentAccess,
    ) -> Result<Option<super::ai_subtitles::Intent>, StoreError>;
    async fn ai_subtitle_viewer(
        &self,
        viewer: super::ai_subtitles::Viewer,
    ) -> Result<bool, StoreError>;
    async fn ai_subtitle_excluded_from_schedule(
        &self,
        source: super::subtitle_translation::SourceRevision,
    ) -> Result<bool, StoreError>;
    async fn delete_ai_subtitle_track(
        &self,
        source: super::subtitle_translation::SourceRevision,
        track_id: &str,
    ) -> Result<(), StoreError>;
    async fn text_translation_request_receipt(
        &self,
        user_id: i64,
        request_id: &str,
        digest: &str,
    ) -> Result<Option<serde_json::Value>, StoreError>;
    async fn publish_text_translation_slice(
        &self,
        input: super::subtitle_text_translation::PublishTextSlice,
    ) -> Result<bool, StoreError>;
    async fn read_text_translation_cues(
        &self,
        source: JobPayload,
    ) -> Result<Vec<super::subtitle_text_translation::TextTranslationCue>, StoreError>;

    async fn write_translation_settings(
        &self,
        request: super::subtitle_translation_settings::TranslationSettingsWrite,
    ) -> Result<serde_json::Value, StoreError>;
    async fn read_subtitle_translation(
        &self,
        request: super::subtitle_translation_read::TranslationRead,
    ) -> Result<Vec<serde_json::Value>, StoreError>;
    async fn read_shared_captions(
        &self,
        request: super::shared_caption_read::GrantCaptionRead,
    ) -> Result<Vec<serde_json::Value>, StoreError>;
    async fn acquire_translation_lease(
        &self,
        request: super::subtitle_translation_read::AcquireTranslationLease,
    ) -> Result<Option<serde_json::Value>, StoreError>;
    async fn mutate_subtitle_translation(
        &self,
        request: super::subtitle_translation_mutation::TranslationMutation,
    ) -> Result<serde_json::Value, StoreError>;
    async fn bind_translation_source(
        &self,
        request: super::subtitle_translation_publication::BindTranslationSource,
    ) -> Result<bool, StoreError>;
    async fn publish_translation_segment(
        &self,
        request: super::subtitle_translation_publication::PublishTranslationSegment,
    ) -> Result<bool, StoreError>;
    /// Record the complete digest of a provisional asset without re-keying it.
    async fn promote_translation_source(
        &self,
        request: super::subtitle_translation_publication::PromoteTranslationSource,
    ) -> Result<bool, StoreError>;
    /// Retire this node's unpromoted provisional assets from earlier boots,
    /// and discard exactly the unconfirmed cores no live boot can confirm.
    async fn discard_provisional_translation_sources(
        &self,
        request: super::subtitle_translation_publication::DiscardProvisionalSources,
    ) -> Result<(), StoreError>;
    /// Confirm, release or retire this boot's unconfirmed bindings of one
    /// digest-holding asset from the background re-proof of its digest.
    async fn confirm_translation_source(
        &self,
        request: super::subtitle_translation_publication::ConfirmTranslationSource,
    ) -> Result<bool, StoreError>;

    /// File-scoped preparation history for the current catalog source only.
    /// This projection excludes payloads, paths and consumer credentials.
    async fn media_preparation_history(
        &self,
        file_id: i64,
    ) -> Result<serde_json::Value, StoreError>;
    /// Join or renew a viewer's bounded interest in an exact preparation.
    async fn join_analysis_viewer(
        &self,
        interest: AnalysisViewerInterest,
    ) -> Result<bool, StoreError>;
    async fn copy_index_v3_head(
        &self,
        source_key: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Head>, StoreError>;
    /// Listed v3 variants for file preparation and catalogue badges.
    async fn copy_index_v3_candidates(
        &self,
        node: &str,
        probes: &[super::CopyIndexV3Probe],
    ) -> Result<Vec<Vec<String>>, StoreError>;
    /// One head by source key, the variant row it points at, and whether
    /// `node_id` is a recorded holder; primary-key reads only.
    async fn copy_index_v3_variant(
        &self,
        source_key: &str,
        node_id: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Variant>, StoreError>;
    /// Readable heads any origin published for the same catalogue file,
    /// video identity and contract; a consumer proves content equivalence.
    async fn copy_index_v3_healthy_heads(
        &self,
        catalog_namespace: &str,
        source: &super::analysis_coordination::AnalysisCoordinationSource,
    ) -> Result<Vec<super::copy_index_v3::CopyIndexV3Head>, StoreError>;
    async fn copy_index_v3_locations(
        &self,
        contract_key: &str,
        blob_sha256: &str,
    ) -> Result<Vec<super::copy_index_v3::CopyIndexV3Location>, StoreError>;
    /// Record a verified holder of the variant the readable head named by
    /// `source_key` points at; false when that is not this exact variant.
    async fn put_copy_index_v3_location(
        &self,
        source_key: &str,
        location: super::copy_index_v3::CopyIndexV3Location,
    ) -> Result<bool, StoreError>;
    async fn forget_copy_index_v3_location(
        &self,
        contract_key: &str,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<bool, StoreError>;
    /// Drop every holder row of `node_id` for one blob after its local file
    /// was evicted; returns how many rows went.
    async fn forget_copy_index_v3_blob_holder(
        &self,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<u64, StoreError>;
    /// Retire the queued coordination requests targeted at `node_id` that a
    /// previous process left behind (created before `created_before_ms`).
    async fn retire_stranded_analysis_coordination(
        &self,
        node_id: &str,
        created_before_ms: i64,
        now_ms: i64,
        keep: &[String],
    ) -> Result<u64, StoreError>;
    /// Retire one queued coordination request by id, as a stranded one.
    async fn retire_queued_analysis_coordination(
        &self,
        request_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Whether `node_id` is the last listed holder of a readable head's
    /// variant with these bytes.
    async fn copy_index_v3_last_blob_holder(
        &self,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<bool, StoreError>;
    /// End a coordination claim borrowed only for a metadata write, as a
    /// stranded coordinator: cancelled, uncharged, its generation left free.
    async fn retire_analysis_coordination_claim(
        &self,
        claim: &super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Renew a coordination claim and the lease of its open phase. False when
    /// the claim is no longer this one.
    async fn renew_analysis_coordination(
        &self,
        claim: &super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
        lease_expires_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Whether an open phase has used up its turn at a contended reader.
    async fn analysis_phase_turn_is_over(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The code a head was quarantined with at this exact epoch and blob.
    async fn copy_index_v3_quarantine_code(
        &self,
        source_key: &str,
        head_epoch: i64,
        blob_sha256: &str,
    ) -> Result<Option<String>, StoreError>;
    /// The coordination requests a previous process of this node left under
    /// ids beginning with `id_prefix`: queued for it, or running under it.
    async fn predecessor_analysis_coordination_with_prefix(
        &self,
        node_id: &str,
        created_before_ms: i64,
        id_prefix: &str,
    ) -> Result<Vec<super::analysis_coordination::AnalysisCoordination>, StoreError>;
    async fn ensure_copy_index_v3_head(
        &self,
        catalog_namespace: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Head>, StoreError>;
    async fn quarantine_copy_index_v3_head(
        &self,
        request: QuarantineCopyIndexV3Head,
    ) -> Result<bool, StoreError>;
    async fn record_copy_index_source_attestation(
        &self,
        phase: super::analysis_coordination::AnalysisPhysicalPhase,
        attestation: super::copy_index_v3::CopyIndexSourceAttestation,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn copy_index_source_attestation(
        &self,
        origin_node_id: &str,
        file_id: i64,
        object_version: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexSourceAttestation>, StoreError>;
    async fn establish_analysis_coordination(
        &self,
        request_id: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        now_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordination>, StoreError>;
    async fn analysis_coordination(
        &self,
        request_id: &str,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordination>, StoreError>;
    async fn claim_analysis_coordination(
        &self,
        request_id: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        node_id: &str,
        expected_fence: i64,
        now_ms: i64,
        expires_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordinationClaim>, StoreError>;
    async fn begin_analysis_source_phase(
        &self,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        expected_sequence: i64,
        now_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisPhysicalPhase>, StoreError>;
    async fn finish_analysis_source_phase(
        &self,
        phase: super::analysis_coordination::AnalysisPhysicalPhase,
    ) -> Result<bool, StoreError>;
    async fn analysis_source_phase_current(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn join_artifact_viewer(
        &self,
        interest: ArtifactViewerInterest,
    ) -> Result<bool, StoreError>;
    async fn analysis_preparation_observation(
        &self,
        request_id: &str,
        now_ms: i64,
    ) -> Result<Option<AnalysisPreparationObservation>, StoreError>;
    async fn embedding_for(
        &self,
        item_id: i64,
        content_digest: &str,
        model_digest: &str,
    ) -> Result<super::background_jobs_embeddings::EmbeddingLookup, StoreError>;
    async fn write_subtitle_configuration(
        &self,
        request: super::background_jobs_transcription::SubtitleConfigurationWrite,
    ) -> Result<bool, StoreError>;
    async fn observe_subtitle_job(
        &self,
        request: super::background_jobs_transcription::ObserveSubtitleJob,
    ) -> Result<bool, StoreError>;
    async fn publish_subtitle_model(
        &self,
        request: super::background_jobs_transcription::PublishSubtitleModel,
    ) -> Result<bool, StoreError>;
    async fn subtitle_model_receipts(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_transcription::SubtitleModelReceipt>, StoreError>;
    async fn subtitle_engine_receipts(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_transcription::SubtitleEngineReceipt>, StoreError>;
    async fn publish_transcription_job(
        &self,
        request: super::background_jobs_transcription::PublishTranscription,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_embedding_job(
        &self,
        request: super::background_jobs_embeddings::PublishEmbeddingJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_probe_job(
        &self,
        request: super::background_jobs_probe::PublishProbeJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn apply_probe_job(
        &self,
        request: super::background_jobs_probe::ApplyProbeJob,
    ) -> Result<bool, StoreError>;
    async fn dv_title_readiness(&self) -> Result<super::dv_title_jobs::TitleReadiness, StoreError>;
    async fn put_dv_fel_verdict(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        verdict: &serde_json::Value,
    ) -> Result<bool, StoreError>;
    async fn request_dv_fel_variant(
        &self,
        file_id: i64,
        request: &crate::transcode::dv_fel_qualification::FelRecipeRequest,
    ) -> Result<bool, StoreError>;
    /// Register exact bounded viewer interest, bootstrapping current title work.
    async fn attach_dv_title_viewer(
        &self,
        request: super::dv_title_jobs::TitleViewerRequest,
    ) -> Result<bool, StoreError>;
    async fn dv_title_playback_demands(
        &self,
        after: i64,
        now_ms: i64,
        file_id: Option<i64>,
    ) -> Result<Vec<super::dv_title_jobs::TitleDemand>, StoreError>;
    async fn dv_title_can_preempt(
        &self,
        candidate_id: &str,
        current_id: &str,
        node: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn request_dv_fel_head(
        &self,
        request: super::dv_title_jobs::FelHeadRequest,
    ) -> Result<bool, StoreError>;
    /// End `node`'s own stale-verdict sweep reopens (it can no longer
    /// measure), up to `limit`; upkeep ends a removed node's. How many.
    async fn retire_dv_fel_requalification(
        &self,
        node: &str,
        now_ms: i64,
        limit: u32,
    ) -> Result<usize, StoreError>;
    async fn dv_fel_verdict_counts(&self, identity: &str) -> Result<(u64, u64), StoreError>;
    /// The complete FEL titles under `scanner` whose verdict another FEL
    /// identity measured that `node`'s `Requalify` turns should take: first
    /// those its sweep already reopened and it may claim now, then settled
    /// ones with no title job in flight.
    async fn dv_fel_stale_titles(
        &self,
        identity: &str,
        scanner: &str,
        node: &str,
        now_ms: i64,
        limit: u32,
    ) -> Result<Vec<i64>, StoreError>;
    /// Retire the FEL state no lookup reads on up to `limit` titles: every
    /// FEL key on a title whose complete-title scan rules out a full layer
    /// (MEL), else pre-v4 verdicts, requests and the v1 verdict. The number
    /// rewritten (zero once none remain).
    async fn retire_obsolete_dv_fel(&self, limit: u32) -> Result<u64, StoreError>;
    /// Reopen settled Profile 7 enhancement-layer titles whose M7 outcome is
    /// missing, or `unsupported` under another M7 `identity` or fitted table
    /// (under `fit_version`), marking each reopen `pending` for both.
    async fn reopen_stale_dv_m7_titles(
        &self,
        identity: &str,
        fit_version: &str,
        limit: u32,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError>;
    /// The M7 outcome recorded for the file's current title generation.
    async fn dv_m7_title_outcome(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_m7_outcomes::M7TitleOutcomeRecord>, StoreError>;
    /// Forget the M7 outcomes of the item's files' current title
    /// generations, so the idle sweep re-evaluates them. Returns how many.
    async fn clear_dv_m7_title_outcomes(&self, item_id: i64) -> Result<u64, StoreError>;
    async fn dv_title_demands(
        &self,
        scanner: &str,
        after: i64,
        now_ms: i64,
    ) -> Result<Vec<super::dv_title_jobs::TitleDemand>, StoreError> {
        self.dv_title_demands_through(scanner, None, None, after, i64::MAX, now_ms)
            .await
    }
    /// Page the current maintenance demands in a fixed (after, through] revision range,
    /// of one kind of work or of both.
    async fn dv_title_demands_through(
        &self,
        scanner: &str,
        generation: Option<i64>,
        work: Option<super::dv_title_jobs::TitleWork>,
        after: i64,
        through: i64,
        now_ms: i64,
    ) -> Result<Vec<super::dv_title_jobs::TitleDemand>, StoreError>;
    /// Read a recent native FEL target independently of the maintenance cursor.
    async fn dv_title_demand_for_file(
        &self,
        scanner: &str,
        generation: i64,
        file_id: i64,
        now_ms: i64,
    ) -> Result<Option<super::dv_title_jobs::TitleDemand>, StoreError>;
    /// Record a viewer's Prepare request on the title's demand row; see
    /// `dv_title_jobs::request_prepare`. Not a waiter: nothing settles or
    /// cancels the title when the request lapses.
    async fn request_dv_title_prepare(
        &self,
        request: super::dv_title_jobs::PrepareTitleRequest,
    ) -> Result<super::dv_title_jobs::PrepareTitleOutcome, StoreError>;
    /// Unexpired Prepare requests after the (expiry, revision) cursor.
    async fn dv_title_prepared_files(
        &self,
        after: (i64, i64),
        now_ms: i64,
        limit: usize,
    ) -> Result<Vec<super::dv_title_jobs::PreparedTitle>, StoreError>;
    /// The expiry of the unexpired Prepare request on `file_id`, if any.
    async fn dv_title_prepare_until(
        &self,
        file_id: i64,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError>;
    async fn bind_dv_title_demand(
        &self,
        revision: i64,
        scanner: &str,
        generation: i64,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError>;
    /// Re-point settled title verdicts `scanner` reproduces from its named
    /// predecessors, keeping their aggregates; see `dv_title_jobs::carry_forward`.
    async fn carry_forward_dv_title_verdicts(
        &self,
        scanner: &str,
        generation: i64,
        predecessors: &[String],
    ) -> Result<u64, StoreError>;
    async fn active_dv_levels_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError>;
    async fn active_hdr10plus_generation_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError>;
    /// Generated HDR10+ at `version`, for the Activity page: titles scanned
    /// and titles judged unscannable for their current identity, and scans
    /// waiting because their storage starved them.
    async fn hdr10plus_generation_counts(
        &self,
        version: &str,
    ) -> Result<Hdr10PlusGenerationCounts, StoreError>;
    /// Record a title's generated HDR10+ (or its failure verdict) and
    /// complete its job, atomically and only under the job's running fence.
    async fn publish_hdr10plus_generation_job(
        &self,
        token: JobToken,
        generation: &super::hdr10plus_generated::Hdr10PlusGeneration,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Graft the levels record and record the title's active-area outcome
    /// (the `dv_active_area` row), then complete the job, atomically under
    /// its running fence; `false` when the fence or the source moved.
    async fn publish_dv_levels_job(
        &self,
        token: JobToken,
        record: &crate::scan::dv_levels::DvLevelsRecord,
        active_area: &crate::scan::dv_active_area::StoredOutcome,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The active-area outcome recorded for the file's current source;
    /// `None` (a miss) when there is none or it was read from an earlier
    /// size or mtime.
    async fn dv_active_area(
        &self,
        file_id: i64,
    ) -> Result<Option<crate::scan::dv_active_area::StoredOutcome>, StoreError>;
    async fn active_audio_equivalence_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError>;
    /// Graft the measured record and complete the job under its running
    /// fence, atomically; `false` when the fence or the source moved.
    async fn publish_audio_equivalence_job(
        &self,
        token: JobToken,
        record: &crate::scan::audio_equivalence::AudioEquivalenceRecord,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn publish_dv_title_job(
        &self,
        request: super::dv_title_jobs::PublishTitleJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    /// Persist a bounded measurement without settling the title attempt.
    async fn record_dv_m7_receipt(
        &self,
        request: super::dv_m7_receipts::RecordM7Receipt,
    ) -> Result<bool, StoreError>;

    async fn record_dv_m7_title_facts(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        stats: &crate::scan::dv_title::DvTitleStats,
    ) -> Result<bool, StoreError>;

    async fn anchor_dv_m7_candidate(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        plan: super::dv_m7_attempts::M7CandidatePlan,
    ) -> Result<super::dv_m7_attempts::M7CandidateAnchor, StoreError>;

    async fn legacy_m7_rate_stop(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        fit_table: [u8; 32],
    ) -> Result<Option<super::dv_m7_attempts::M7LegacyRateStop>, StoreError>;
    async fn supersede_m7_rate_stop(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        legacy: &super::dv_m7_attempts::M7LegacyRateStop,
        fit_table: [u8; 32],
        plan: super::dv_m7_attempts::M7CandidatePlan,
    ) -> Result<super::dv_m7_attempts::M7CandidateAnchor, StoreError>;
    async fn dv_m7_candidate_slots(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
    ) -> Result<Option<super::dv_m7_attempts::M7CandidateLedger>, StoreError>;

    async fn reserve_dv_m7_candidate_slot(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        intent: super::dv_m7_attempts::M7CandidateIntent,
    ) -> Result<super::dv_m7_attempts::M7CandidateReservation, StoreError>;

    /// Reuse a measurement only for the same current source and experiment.
    async fn dv_m7_receipt(
        &self,
        binding: &crate::transcode::dv_m7_receipt::M7Binding,
        source_probe: &crate::transcode::dv_m7_receipt::M7SourceProbe,
    ) -> Result<Option<crate::transcode::dv_m7_receipt::M7Receipt>, StoreError>;

    /// Offer a content-analysis pass's complete-title aggregate to the
    /// title's current demand.
    async fn publish_dv_title_from_analysis(
        &self,
        output: super::dv_title_jobs::AnalysisTitleOutput,
    ) -> Result<super::dv_title_jobs::AnalysisTitleOutcome, StoreError>;
    /// Profile 7 FEL titles whose F+ fit is missing or stale for `helper`
    /// and `fit_version`, one page in `walk`'s order.
    async fn dv_refit_demands(
        &self,
        helper: &str,
        fit_version: &str,
        include_all: bool,
        walk: super::dv_refit_jobs::RefitWalk,
        limit: u32,
    ) -> Result<Vec<super::dv_refit_jobs::RefitDemand>, StoreError>;
    /// Publish a running F+ attempt's whole curve table in one replicated
    /// write, supersede the file's previous table and settle the job.
    async fn publish_dv_refit_job(
        &self,
        request: super::dv_refit_jobs::PublishRefitJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    /// The file's current F+ curve table, for the source its row describes.
    async fn dv_refit_curves(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_refit_jobs::RefitCurveTable>, StoreError>;
    /// The title row of the file's current F+ table, without its scenes: a
    /// non-authoritative read, from this node's replica where it has one.
    async fn dv_refit_title(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_refit_jobs::RefitTitle>, StoreError>;
    /// One of the file's F+ curve tables by digest: the current one, or one
    /// superseded within the last seven days.
    async fn dv_refit_curves_by_digest(
        &self,
        file_id: i64,
        curve_digest: &str,
    ) -> Result<Option<super::dv_refit_jobs::RefitCurveTable>, StoreError>;
    /// Move a stored F+ table's and outcome's title-scan generation forward
    /// when the newer generation selects the same stream of the same source.
    async fn rebind_dv_refit(
        &self,
        request: super::dv_refit_jobs::RebindRefit,
    ) -> Result<(), StoreError>;
    /// Drop F+ tables superseded more than seven days before `now_ms`, and
    /// outcomes of sources the catalogue no longer has.
    async fn prune_dv_refit(&self, now_ms: i64) -> Result<(), StoreError>;
    /// Profile 7 FEL titles and their current F+ tables, by verdict.
    async fn dv_refit_progress(&self) -> Result<super::dv_refit_jobs::RefitProgress, StoreError>;
    async fn probe_can_preempt_title(
        &self,
        probe_id: &str,
        title_id: &str,
        node: &str,
        now: i64,
    ) -> Result<bool, StoreError>;
    async fn transcode_verification_candidates(
        &self,
        node_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<super::background_jobs_integrity::TranscodeVerificationCandidate>, StoreError>;
    async fn artwork_verification_candidates(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_artwork::ArtworkLocation>, StoreError>;
    async fn verify_artwork_job(
        &self,
        request: super::background_jobs_integrity::VerifyArtwork,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn verify_transcode_job(
        &self,
        request: super::background_jobs_integrity::VerifyTranscode,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn artifact_repairs(
        &self,
        pending_only: bool,
    ) -> Result<Vec<super::background_jobs_integrity::ArtifactRepair>, StoreError>;
    async fn enqueue_artifact_repair(
        &self,
        repair: super::background_jobs_integrity::ArtifactRepair,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn sync_predictions(
        &self,
        request: super::background_jobs_predictions::SyncPredictions,
    ) -> Result<(), StoreError>;
    async fn pending_predictions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::NewAnalysisRequest>, StoreError>;
    async fn preparation_demands(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_preparation::PreparationDemand>, StoreError>;
    async fn hot_artifacts(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_preparation::HotArtifact>, StoreError>;
    async fn transcode_copy_sources(
        &self,
        artifact_key: &str,
    ) -> Result<Vec<super::background_jobs_transcode::TranscodeCopySource>, StoreError>;
    /// Immutable producer provenance, including when all advertised holders expired.
    async fn artwork_variant(
        &self,
        artifact_key: &str,
    ) -> Result<Option<super::background_jobs_artwork::ArtworkLocation>, StoreError>;
    async fn enqueue_artwork_demand(
        &self,
        spec: super::background_jobs_artwork::ArtworkVariantSpec,
        node_id: &str,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn artwork_locations(
        &self,
        artifact_key: &str,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_artwork::ArtworkLocation>, StoreError>;
    async fn publish_artwork_job(
        &self,
        request: super::background_jobs_artwork::PublishArtworkJob,
    ) -> Result<JobPublishOutcome, StoreError>;

    /// Pending compatibility records are an outbox; only the common queue executes them.
    async fn subtitle_job_intents(&self, limit: usize) -> Result<Vec<String>, StoreError>;
    async fn enqueue_subtitle_job(
        &self,
        request: super::AnalysisRequest,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn write_subtitle_job(
        &self,
        request: super::background_jobs_subtitle::WriteSubtitleJob,
    ) -> Result<bool, StoreError>;

    async fn update_provider_budget(
        &self,
        request: super::background_jobs_provider::ProviderBudgetRequest,
    ) -> Result<super::background_jobs_provider::ProviderBudgetOutcome, StoreError>;
    async fn storage_domains(
        &self,
    ) -> Result<Vec<super::background_jobs_resources::StorageDomainMapping>, StoreError>;
    async fn save_storage_domains(
        &self,
        mappings: Vec<super::background_jobs_resources::StorageDomainMapping>,
        saved_by: Option<i64>,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError>;
    async fn apply_pending_storage_domains(
        &self,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::StorageDomainApply, StoreError>;
    async fn storage_domain_state(
        &self,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::StorageDomainState, StoreError>;
    async fn advertise_library_turn(
        &self,
        job_id: &str,
        revision: i64,
        node: &str,
        roots: &[std::path::PathBuf],
        capacity: LibraryTurnCapacity,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn enqueue_library_work(
        &self,
        request: NewLibraryWork,
    ) -> Result<EnqueueOutcome, StoreError>;
    /// Admit targeted library work that every node offers again and again
    /// until its result is visible. An equivalent offer that is still pending,
    /// or that was made less than `interval_ms` ago and has finished, answers
    /// for this one ([`EnqueueOutcome::Existing`]).
    async fn offer_library_work(
        &self,
        request: NewLibraryWork,
        interval_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn library_work_requests(
        &self,
        query: LibraryWorkQuery,
    ) -> Result<Vec<LibraryWorkRecord>, StoreError>;
    async fn complete_library_work(&self, request: CompleteLibraryWork)
        -> Result<bool, StoreError>;
    /// Admit targeted library work with its contract v2 sidecar in the same
    /// transaction. A `(key_hash, request_key)` already taken aborts the whole
    /// admission; the caller then answers with the request that holds it.
    async fn enqueue_library_work_v2(
        &self,
        request: NewLibraryWork,
        seed: super::scan_request_v2::ScanRequestV2Seed,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn scan_request_v2(
        &self,
        request_id: &str,
    ) -> Result<Option<super::scan_request_v2::ScanRequestV2>, StoreError>;
    /// The request a creating key's idempotency key names, if any.
    async fn scan_request_by_key(
        &self,
        key_hash: &str,
        request_key: &str,
    ) -> Result<Option<String>, StoreError>;
    async fn set_scan_request_waiting_on(
        &self,
        request_id: &str,
        waiting_on: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Set `waiting_on` on every pending request of one library job.
    async fn set_library_job_waiting_on(
        &self,
        job_id: &str,
        waiting_on: &str,
        now_ms: i64,
    ) -> Result<u64, StoreError>;
    async fn set_scan_request_files(
        &self,
        request_id: &str,
        files: &[super::scan_request_v2::PlacedReport],
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn bind_library_job(&self, request: BindLibraryJob) -> Result<bool, StoreError>;
    async fn bind_transcode_job_recipe(
        &self,
        token: JobToken,
        recipe_hash: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn join_offline_job(
        &self,
        request: JoinOfflineJob,
    ) -> Result<Option<EnqueueOutcome>, StoreError>;
    async fn import_legacy_jobs(&self, now_ms: i64) -> Result<bool, StoreError>;
    async fn job_migration_status(&self) -> Result<JobMigrationStatus, StoreError>;
    async fn enqueue_fragment_job(
        &self,
        request: EnqueueFragmentJob,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn job_waiters(&self, query: WaiterQuery) -> Result<WaiterPage, StoreError>;
    async fn delivery_intents(&self, now_ms: i64) -> Result<Vec<DeliveryIntent>, StoreError>;
    async fn enqueue_delivery(
        &self,
        intent: DeliveryIntent,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError>;
    /// Authoritative single-job lookup for ownership-sensitive cleanup.
    async fn background_job(&self, id: &str) -> Result<Option<BackgroundJob>, StoreError>;
    /// Prefer an existing queued title scan or refit on the next ordinary
    /// priority turn. This request does not change its interests or leases.
    async fn prioritize_enhancement_job(&self, id: &str, now_ms: i64) -> Result<bool, StoreError>;
    /// Move a queued job of any kind to the front of every node's claim
    /// order: the same administrator priority the DV lane reads for its
    /// enhancement jobs, which ranks the job above every other in each
    /// candidate listing. Interests, leases and placement are unchanged.
    async fn front_background_job(&self, id: &str, now_ms: i64)
        -> Result<FrontOutcome, StoreError>;
    /// Pin a queued job so only `node_id` claims it (the job's
    /// `target_node_id`, which every claim and listing already filters on),
    /// or clear its pin with `None`. Refuses (returns `false`) a job that is
    /// no longer queued, one whose payload names its node, and a pin to a
    /// node that has left the cluster.
    async fn pin_background_job(
        &self,
        id: &str,
        node_id: Option<&str>,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The Activity overview's bounded history reads.
    /// The failed analysis requests among them are only those a retry could
    /// help, judged against `live_engines` (`None`: the inventory is unknown,
    /// so no engine counts as retired).
    async fn job_overview(
        &self,
        now_ms: i64,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<JobOverviewObservation, StoreError>;
    /// One page of the Activity list.
    async fn list_job_rows(&self, query: JobListQuery) -> Result<JobListPage, StoreError>;
    /// The newest later run of a failed or cancelled job (its retry by any
    /// path); `None` for any other job or when there is none.
    async fn latest_job_run(&self, job_id: &str) -> Result<Option<JobRetry>, StoreError>;
    /// Failed analysis requests that never had a job, last error `code`, with
    /// no live or superseding later request, that a retry could help (as in
    /// [`Self::job_overview`]): what a cause retry acts on.
    /// With `node_id`, only requests for that target node. Oldest first,
    /// strictly after `after`, at most `limit`.
    async fn analysis_request_failures(
        &self,
        code: &str,
        node_id: Option<&str>,
        after: Option<RequestFailure>,
        limit: usize,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<Vec<RequestFailure>, StoreError>;
    /// None while a replicated store is waiting for the additive schema.
    async fn enhancement_job_priority(&self, id: &str) -> Result<Option<bool>, StoreError>;
    /// Bounded rotation over due, prioritized jobs for the ordinary DV lane.
    async fn prioritized_enhancement_jobs(
        &self,
        node_id: &str,
        after_id: &str,
        now_ms: i64,
    ) -> Result<Vec<PrioritizedEnhancementJob>, StoreError>;
    /// Original immutable publication command for this exact claim ID.
    /// A caller must compare its full request and positive result to the
    /// retained artifact; the command grants no physical custody.
    async fn encoded_output_publication(
        &self,
        claim_id: &str,
    ) -> Result<Option<EncodedOutputPublicationRecord>, StoreError>;
    async fn background_staging_jobs(&self, node_id: &str) -> Result<Vec<String>, StoreError>;
    async fn enqueue_job(&self, request: EnqueueJob) -> Result<EnqueueOutcome, StoreError>;
    /// [`Self::enqueue_job`] for a step that finishes work already accepted:
    /// a follow-on a running job or a claimed request must enqueue to
    /// complete (`parent` names that work, for the record). A drain never
    /// declines it; every other admission rule applies.
    async fn enqueue_continuation(
        &self,
        request: EnqueueJob,
        parent: &str,
    ) -> Result<EnqueueOutcome, StoreError>;
    /// A fresh administrator interest, never resurrection of old consumers.
    /// Fragment builds use the domain analysis generation path instead.
    /// `target_node_id` pins the new job to that node in the same
    /// transaction that enqueues it, so no other node can claim it first.
    async fn retry_background_job(
        &self,
        job_id: &str,
        request_id: &str,
        user_id: i64,
        now_ms: i64,
        target_node_id: Option<&str>,
    ) -> Result<Option<EnqueueOutcome>, StoreError>;
    /// Atomically advance the discovery lease with the admission verdict.
    async fn enqueue_job_fenced(
        &self,
        request: EnqueueJob,
        lease: crate::cluster::coordination::Lease,
        replacement: crate::cluster::coordination::Lease,
    ) -> Result<EnqueueOutcome, StoreError>;
    async fn claim_job(&self, request: ClaimJob) -> Result<ClaimOutcome, StoreError>;
    /// [`Self::claim_job`], also saying how it ended: proposed, settled by
    /// the authoritative pre-read, or skipped because this node's applied
    /// replica shows the claim statement refusing it.
    async fn claim_job_attempt(&self, request: ClaimJob) -> Result<ClaimAttempt, StoreError>;
    /// Automatic scan files sharing reader capacity with a due, explicitly
    /// requested subtitle finish. A local scheduling hint, never a grant.
    async fn scans_behind_subtitles(
        &self,
        files: &[i64],
        node: &str,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError>;
    /// The local claim verdict for a claim of `job_id` at the revision this
    /// node's applied replica holds, read from that replica alone: no quorum
    /// read, nothing written. `None` on SQLite, without a replica, or for a
    /// row the claim's pre-read answers itself.
    async fn claim_verdict(
        &self,
        job_id: &str,
        kind: JobKind,
        node_id: &str,
        now_ms: i64,
    ) -> Result<Option<ClaimVerdict>, StoreError>;
    /// Record that this node could run the asked jobs but for taken readers,
    /// so their group gets its turn (`reader_turns`). Ask only for jobs this
    /// node can execute: a want holds a free reader for up to a minute.
    /// Whether anything was recorded.
    async fn want_reader_for_jobs(
        &self,
        jobs: &[String],
        node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Queued jobs of `kind` that wait for a reader and whose group has no
    /// fresh want, a page for each key: the caller picks one this node can
    /// execute and passes it to [`Self::want_reader_for_jobs`]. This
    /// process's own rows, and none while nothing is contended. `after` names
    /// the job each key's page starts at; a page goes round past the newest.
    async fn jobs_waiting_for_reader(
        &self,
        kind: JobKind,
        node_id: &str,
        now_ms: i64,
        after: &std::collections::BTreeMap<String, ReaderWaitCursor>,
    ) -> Result<Vec<ReaderWait>, StoreError>;
    /// [`Self::want_reader_for_jobs`] for the analysis requests this node's
    /// claim would take. Asked after a claim that found none.
    async fn want_reader_for_analysis(
        &self,
        claimant: super::reader_turns::AnalysisClaimant,
    ) -> Result<bool, StoreError>;
    /// [`Self::want_reader_for_jobs`] for a claimed copy coordinator whose
    /// physical phase was refused: a viewer's start asked for its index.
    async fn want_reader_for_analysis_coordination(
        &self,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Whether a running job has used up its turn at a contended reader.
    async fn reader_turn_is_over(&self, job_id: &str, now_ms: i64) -> Result<bool, StoreError>;
    /// Read the durable claim predicates for one operator-requested job and node.
    async fn explain_job_claim(
        &self,
        request: ClaimJob,
    ) -> Result<Option<ClaimVerdict>, StoreError>;
    /// Narrow entry point shared by voter and learner artifact workers.
    async fn claim_artifact_job(&self, request: ClaimJob) -> Result<ClaimOutcome, StoreError>;
    async fn resolve_claim(&self, request: ResolveClaim) -> Result<ClaimResolution, StoreError>;
    async fn job_labels(&self, ids: &[String]) -> Result<Vec<JobLabel>, StoreError>;
    async fn job_counts(&self, now_ms: i64) -> Result<Vec<JobCount>, StoreError>;
    async fn recent_job_completions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<NodeJobCompletions>, StoreError>;
    async fn source_io_holders(&self, now_ms: i64) -> Result<Vec<SourceIoHolder>, StoreError>;
    async fn register_foreground_source(
        &self,
        owner: super::background_jobs_resources::ForegroundSourceOwner,
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError>;
    async fn project_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
        projection: super::background_jobs_resources::ForegroundSourceProjection,
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError>;
    async fn release_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The files among these whose disk a viewer's job or analysis wants, for
    /// work that would outrank it there.
    async fn files_viewers_wait_for(
        &self,
        file_ids: Vec<i64>,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError>;
    async fn foreground_source_pressure(
        &self,
        file_id: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn placement_source_pressure(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::SourcePlacementPressure, StoreError>;
    async fn list_foreground_source_owners(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_resources::ForegroundSourceToken>, StoreError>;
    async fn resolve_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError>;
    /// Collects expired source leases (garbage collection; capacity already
    /// freed at expiry plus the grace).
    async fn reap_expired_source_leases(&self, now_ms: i64) -> Result<(), StoreError>;
    /// Return every running job whose lease expired at least
    /// [`EXPIRED_LEASE_SWEEP_GRACE_MS`] before `now_ms` to the queue with the
    /// claim takeover's fenced bookkeeping: one charged attempt,
    /// `lease_expired` appended, fence and revision bumped, owner cleared and
    /// the attempt ended `lease_expired`. The expired worker's source lease
    /// stays charged against other claims until its own expiry plus grace,
    /// as after a takeover; a job with no attempt left is settled by
    /// [`Self::maintain_jobs`]. Idempotent and CAS-safe.
    async fn requeue_expired_running_jobs(&self, now_ms: i64) -> Result<(), StoreError>;
    /// Authoritative lookup of the owner's source lease by its id.
    async fn resolve_background_source_custody(
        &self,
        token: super::background_jobs_resources::BackgroundSourceCustodyToken,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceCustodyToken>, StoreError>;
    async fn register_background_source_custody(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::BackgroundSourceRegistration, StoreError>;
    async fn claim_analysis_source_phase_service(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceServiceGrant>, StoreError>;
    async fn claim_background_source_service(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceServiceGrant>, StoreError>;
    async fn release_background_source_custody(
        &self,
        token: super::background_jobs_resources::BackgroundSourceCustodyToken,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn close_read_attestation_source_lease(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn suspend_playback_analysis_interest(
        &self,
        receipt: super::background_jobs_resources::PlaybackAnalysisSuspension,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::PlaybackAnalysisSuspension>, StoreError>;
    async fn restore_playback_analysis_interest(
        &self,
        receipt: super::background_jobs_resources::PlaybackAnalysisSuspension,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn background_source_may_continue(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// The claim's source-capacity rule asked again of a claimed analysis
    /// request, leaving out what the request itself holds: the decision the
    /// claim made, carried through the read (before hashing, while hashing
    /// and before submission). Reads the ledger rows the claim read.
    async fn analysis_source_admission(
        &self,
        request_id: &str,
        owner_node_id: &str,
        fence: i64,
        now_ms: i64,
    ) -> Result<AnalysisSourceAdmission, StoreError>;
    /// Fragment-index requests executed by `node_id` whose result reached
    /// their target (state `ready`, which settlement sets only once the
    /// target holds the index), settled at or after `since_ms`.
    async fn analysis_completions_executed_by(
        &self,
        node_id: &str,
        since_ms: i64,
    ) -> Result<i64, StoreError>;
    async fn pause_background_source(
        &self,
        token: JobToken,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn resume_background_source(
        &self,
        token: JobToken,
        now_ms: i64,
    ) -> Result<bool, StoreError>;

    async fn job_attempts(&self, job_id: &str) -> Result<Vec<JobAttemptObservation>, StoreError>;
    async fn list_jobs(&self, query: JobQuery) -> Result<JobPage, StoreError>;
    /// The newest queued, running or cancelling job of `kind` for this exact
    /// source generation (`file_id`, size, mtime), read through the
    /// file-scoped index; `None` when none is in flight. A job for an earlier
    /// generation of the file is not this file's current work.
    async fn active_file_job(
        &self,
        kind: JobKind,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<Option<BackgroundJob>, StoreError>;
    async fn job_candidates(&self, query: CandidateQuery) -> Result<CandidatePage, StoreError>;
    async fn renew_jobs(&self, request: RenewJobs) -> Result<Vec<RenewOutcome>, StoreError>;
    /// Node-local continuation artifacts still referenced by live jobs or
    /// analysis requests. Used only for orphan retention.
    async fn source_checkpoint_artifacts(&self, node_id: &str) -> Result<Vec<String>, StoreError>;
    /// Save resumable input under an exact analysis request incarnation.
    async fn checkpoint_analysis_source(
        &self,
        request: super::fragment_index_cluster::AnalysisRequest,
        checkpoint: serde_json::Value,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Save resumable input without releasing the running attempt's source
    /// reservation or advancing its ownership revision.
    async fn checkpoint_job(
        &self,
        token: JobToken,
        checkpoint: serde_json::Value,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// True acknowledges this token's transition. Read current job state
    /// separately: per-interest reduction and a new claim may advance it.
    async fn settle_job(&self, request: SettleJob) -> Result<bool, StoreError>;
    async fn fail_fragment_job(&self, request: FragmentJobFailure) -> Result<bool, StoreError>;
    async fn cancel_job(&self, request: CancelJob) -> Result<Option<BackgroundJob>, StoreError>;
    /// Fence a bounded batch of retired whole-file transcription jobs.
    async fn supersede_whole_file_subtitle_jobs(&self, now_ms: i64) -> Result<bool, StoreError>;
    /// Cancel a viewer's complete-output preparation only while queued and
    /// with only its original waiter, in the same transaction as the update.
    async fn cancel_unshared_output_job(&self, request: CancelJob) -> Result<bool, StoreError>;
    /// Give a queued complete-output preparation the catalog of the newest
    /// playback that joined it. The catalog only lets the job restore its
    /// selected candidate against the planning snapshot current when it runs,
    /// so the newest one is the one most likely to still restore; the output
    /// itself (every other payload field) must be identical. Only a row no
    /// worker has ever claimed is changed, and its revision moves so a claim
    /// read against the old payload loses its compare-and-swap.
    async fn refresh_output_job_catalog(
        &self,
        request: RefreshOutputJobCatalog,
    ) -> Result<bool, StoreError>;
    async fn cancel_waiter(
        &self,
        request: CancelWaiter,
    ) -> Result<Option<CancelWaiterOutcome>, StoreError>;
    /// At most 128 rows per upkeep category; no Raft write when nothing is due.
    async fn maintain_jobs(&self, now_ms: i64) -> Result<bool, StoreError>;
    async fn publish_transcode_job(
        &self,
        request: PublishTranscodeJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_copy_output_job(
        &self,
        request: PublishCopyOutputJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_encoded_output_job(
        &self,
        request: PublishEncodedOutputJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_fragment_job(
        &self,
        request: PublishFragmentJob,
    ) -> Result<JobPublishOutcome, StoreError>;
    async fn publish_copy_index_v3(
        &self,
        request: PublishCopyIndexV3,
    ) -> Result<JobPublishOutcome, StoreError>;
}

/// What [`BackgroundJobStore::analysis_source_admission`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalysisSourceAdmission {
    /// The claim's rule still admits this read.
    Admit,
    /// The rule refuses it now; the reason names the term that refused.
    Yield(&'static str),
    /// The row is no longer this owner's running, uncancelled fence.
    NotOwned,
}

impl AnalysisSourceAdmission {
    fn from_verdict(verdict: &str) -> Self {
        match verdict {
            "admit" => Self::Admit,
            "not_owned" => Self::NotOwned,
            // The reasons `analysis_source_capacity_terms` names.
            "foreground_source" => Self::Yield("foreground_source"),
            "domain_readers_full" => Self::Yield("domain_readers_full"),
            "background_reader_busy" => Self::Yield("background_reader_busy"),
            _ => Self::Yield("source_capacity"),
        }
    }
}

tokio::task_local! {
    /// The Store method a queue-bridge statement is issued for, when its
    /// caller names one (D3b, review S5 of D3a): the bridge's
    /// `TimedClient` operations carry it as their method label instead of
    /// the generic `queue_sql`. Labels only; nothing reads it to decide.
    static QUEUE_METHOD: &'static str;
}

/// Run `body` with its queue-bridge statements labelled `method`.
pub(super) async fn queue_method<F: std::future::Future>(
    method: &'static str,
    body: F,
) -> F::Output {
    QUEUE_METHOD.scope(method, body).await
}

/// The label of a queue-bridge statement: the Store method that named one
/// ([`queue_method`]), else the bridge's own `queue_sql`.
#[cfg(feature = "hiqlite-store")]
pub(super) fn queue_label() -> &'static str {
    QUEUE_METHOD
        .try_with(|method| *method)
        .unwrap_or("queue_sql")
}

/// Narrow internal SQL bridge: callers cannot submit SQL through Store.
/// Authority reads use the replicated leader barrier; listing is advisory.
#[async_trait]
pub(super) trait QueueSql: Send + Sync {
    async fn enhancement_admin_priority_schema_ready(&self) -> Result<bool, StoreError> {
        Ok(true)
    }
    async fn source_service_command_table(&self) -> Result<&'static str, StoreError> {
        Ok("background_job_source_commands")
    }
    async fn queue_transaction(&self, statements: Vec<(String, String)>) -> Result<(), StoreError>;
    async fn queue_sql(
        &self,
        sql: String,
        request: String,
        mutation: bool,
        authoritative: bool,
    ) -> Result<Vec<String>, StoreError>;

    /// Run a read on this process's own applied replica. `None` when there is
    /// none: the SQLite store is its own authority (its claims must not start
    /// skipping), and a remote-authority client has no replica. A replica can
    /// lag, so only a read whose stale answer is safe may use this.
    async fn local_replica_sql(
        &self,
        _sql: String,
        _request: String,
    ) -> Result<Option<Vec<String>>, StoreError> {
        Ok(None)
    }
}

/// The attempt's ownership, its payload, and the file's current source, in
/// one snapshot: what publication requires of the writer.
pub(super) fn file_job_ownership_sql(kind: &str, body: &str, file: &str) -> String {
    format!(
        r#"job.state='running' AND job.kind='{kind}' AND job.payload_version=1
 AND job.owner_node_id=json_extract({body},'$.token.node_id') AND job.owner_boot_id=json_extract({body},'$.token.boot_id')
 AND job.claim_id=json_extract({body},'$.token.claim_id') AND job.fence=json_extract({body},'$.token.fence')
 AND job.revision=json_extract({body},'$.token.revision') AND job.revision<9223372036854775807
 AND job.lease_expires_ms=json_extract({body},'$.token.lease_expires_ms') AND job.lease_expires_ms>json_extract({body},'$.now_ms')
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id)
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources r WHERE r.job_id=job.id
  AND NOT EXISTS(SELECT 1 FROM background_job_reservations h WHERE h.job_id=job.id AND h.fence=job.fence
   AND h.resource_key=r.resource_key AND h.expires_at_ms>=job.lease_expires_ms))
 AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=job.id AND w.state='pending'
  AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract({body},'$.now_ms')))
 AND json_extract(job.payload_json,'$.file_id')={file}
 AND EXISTS(SELECT 1 FROM files f WHERE f.id={file}
  AND f.size=json_extract(job.payload_json,'$.source_size') AND f.mtime=json_extract(job.payload_json,'$.source_mtime'))"#
    )
}

// Use the common job and waiter histories. This distinct job kind has no
// generic success settlement and never creates a fragment-index result.
const PUBLISH_SOUNDTRACK_SQL: &str = r#"
UPDATE background_jobs AS job
SET state = 'succeeded', result_ref = json_extract($1,'$.result_ref'),
    owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
    last_error_code = NULL, revision = revision + 1, updated_at_ms = json_extract($1,'$.now')
WHERE job.kind = json_extract($1,'$.kind') AND job.payload_version = 1 AND job.state = 'running'
  AND job.id = json_extract($1,'$.token.job_id')
  AND job.fence = json_extract($1,'$.token.fence')
  AND job.revision = json_extract($1,'$.token.revision') AND job.revision < 9223372036854775807
  AND job.owner_node_id = json_extract($1,'$.token.node_id') AND job.target_node_id = job.owner_node_id
  AND job.owner_boot_id = json_extract($1,'$.token.boot_id')
  AND job.claim_id = json_extract($1,'$.token.claim_id')
  AND job.lease_expires_ms = json_extract($1,'$.token.lease_expires_ms')
  AND job.lease_expires_ms > json_extract($1,'$.now')
  AND json_extract(job.payload_json,'$.source_object_version') = json_extract($1,'$.object')
  AND json_extract(job.payload_json,'$.demand_key') = json_extract($1,'$.demand')
  AND EXISTS (SELECT 1 FROM files f WHERE f.id = json_extract(job.payload_json,'$.file_id')
      AND f.size = json_extract(job.payload_json,'$.source_size')
      AND f.mtime = json_extract(job.payload_json,'$.source_mtime'))
  AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || job.owner_node_id)
  AND NOT EXISTS (SELECT 1 FROM background_job_required_resources r WHERE r.job_id = job.id
      AND NOT EXISTS (SELECT 1 FROM background_job_reservations h WHERE h.job_id = job.id
          AND h.fence = job.fence AND h.resource_key = r.resource_key
          AND h.expires_at_ms >= job.lease_expires_ms))
  AND EXISTS (SELECT 1 FROM background_job_waiters w WHERE w.job_id = job.id
      AND w.state = 'pending' AND (w.deadline_ms IS NULL OR w.deadline_ms > json_extract($1,'$.now')))
"#;

macro_rules! soundtrack_publication_observation {
    () => {
        r#"
FROM background_jobs job JOIN background_job_attempts attempt
    ON attempt.job_id = job.id AND attempt.fence = job.fence
WHERE job.kind = json_extract($1,'$.kind') AND job.state = 'succeeded'
  AND job.id = json_extract($1,'$.token.job_id') AND job.result_ref = json_extract($1,'$.result_ref')
  AND json_extract(job.payload_json,'$.source_object_version') = json_extract($1,'$.object')
  AND json_extract(job.payload_json,'$.demand_key') = json_extract($1,'$.demand')
  AND attempt.fence = json_extract($1,'$.token.fence') AND attempt.outcome = 'succeeded'
  AND attempt.claim_id = json_extract($1,'$.token.claim_id')
  AND attempt.owner_node_id = json_extract($1,'$.token.node_id')
  AND attempt.owner_boot_id = json_extract($1,'$.token.boot_id')
"#
    };
}

const COMPLETE_SOUNDTRACK_WAITERS_SQL: &str = concat!(
    r#"
UPDATE background_job_waiters
SET state = CASE WHEN deadline_ms <= json_extract($1,'$.now') THEN 'cancelled' ELSE 'succeeded' END,
    result_ref = CASE WHEN deadline_ms <= json_extract($1,'$.now') THEN NULL ELSE json_extract($1,'$.result_ref') END,
    updated_at_ms = json_extract($1,'$.now')
WHERE job_id = json_extract($1,'$.token.job_id') AND state = 'pending'
  AND (target_node_id IS NULL OR target_node_id = json_extract($1,'$.token.node_id'))
  AND EXISTS (SELECT 1 "#,
    soundtrack_publication_observation!(),
    ")"
);

const OBSERVE_SOUNDTRACK_PUBLICATION_SQL: &str = concat!(
    "SELECT json_quote(job.result_ref) AS result_json ",
    soundtrack_publication_observation!(),
);

// Claim acknowledgement and renewal reconciliation must not revive a token
// whose library now requires different storage. Return the row and resource
// verdict from one authoritative snapshot, not two independently timed reads.
const CLAIM_RESOURCE_SNAPSHOT: &str = r#"NOT EXISTS (
    SELECT 1 FROM background_job_required_resources required
    WHERE required.job_id = json_extract($1, '$.job_id') AND NOT EXISTS (
        SELECT 1 FROM background_job_reservations held
        WHERE held.job_id = background_jobs.id AND held.fence = background_jobs.fence
            AND held.resource_key = required.resource_key
            AND held.expires_at_ms >= background_jobs.lease_expires_ms)
      AND NOT EXISTS(SELECT 1 FROM background_source_pauses paused,json_each(paused.resource_keys_json) resource
        WHERE paused.job_id=background_jobs.id AND paused.fence=background_jobs.fence
          AND paused.node_id=background_jobs.owner_node_id AND paused.boot_id=background_jobs.owner_boot_id
          AND paused.claim_id=background_jobs.claim_id AND paused.phase='paused' AND resource.value=required.resource_key))"#;

#[derive(Deserialize)]
struct ClaimSnapshot {
    job: BackgroundJob,
    resources_current: i64,
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(value: &str) -> Result<T, StoreError> {
    serde_json::from_str(value)
        .map_err(|error| StoreError::Database(format!("invalid background job row: {error}")))
}

pub(super) async fn enqueue_body<T: QueueSql>(
    store: &T,
    request: &EnqueueJob,
) -> Result<serde_json::Value, StoreError> {
    let fragment_policy = matches!(
        request.payload,
        JobPayload::FragmentIndexBuild { .. } | JobPayload::SubtitleExtract { .. }
    ) || matches!(&request.payload, JobPayload::ArtifactHydrate { artifact_key, .. } if artifact_key.starts_with("fragment:"));
    let limit = if fragment_policy {
        let rows = store.queue_sql("SELECT json_quote(value) AS result_json FROM settings WHERE key = json_extract($1, '$.key')".into(),
            encode(&serde_json::json!({"key": super::keys::ANALYSIS_MAX_ATTEMPTS}))?, false, true).await?;
        let configured: Option<String> = rows.first().map(|row| decode(row)).transpose()?;
        super::bounded_analysis_max_attempts(configured.as_deref())
    } else {
        5
    };
    let mut body = serde_json::to_value(request).map_err(|error| invalid(&error.to_string()))?;
    body["attempt_limit"] = limit.into();
    Ok(body)
}

#[async_trait]
impl<T: QueueSql> BackgroundJobStore for T {
    async fn latest_soundtrack_job(
        &self,
        proof: SoundtrackProof,
        demand_key: &str,
        node: &str,
    ) -> Result<Option<BackgroundJob>, StoreError> {
        if !digest(demand_key) || !identifier(node) {
            return Err(invalid("invalid soundtrack result lookup"));
        }
        let sql = format!(
            "SELECT {JOB_JSON} AS result_json FROM background_jobs
             WHERE kind=json_extract($1,'$.kind') AND dedupe_key=json_extract($1,'$.key')
               AND target_node_id=json_extract($1,'$.node')
             ORDER BY created_at_ms DESC, id DESC LIMIT 1"
        );
        let request = encode(&serde_json::json!({
            "kind":proof.kind(),"key": proof.key(demand_key, node), "node": node,
        }))?;
        self.queue_sql(sql, request, false, true)
            .await?
            .first()
            .map(|row| decode(row))
            .transpose()
    }

    async fn publish_soundtrack(
        &self,
        proof: SoundtrackProof,
        token: &JobToken,
        source_object_version: &str,
        demand_key: &str,
        manifest_sha256: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        token.validate()?;
        if !digest(demand_key)
            || !digest(manifest_sha256)
            || now_ms < 0
            || source_object_version.is_empty()
            || source_object_version.len() > 4096
        {
            return Err(invalid("invalid soundtrack publication"));
        }
        let body = encode(&serde_json::json!({
            "token": token,
            "object": source_object_version,
            "demand": demand_key,
            "kind":proof.kind(),"result_ref": format!("{}:{demand_key}:{manifest_sha256}",proof.tag()),
            "now": now_ms,
        }))?;
        self.queue_transaction(vec![
            (PUBLISH_SOUNDTRACK_SQL.into(), body.clone()),
            (COMPLETE_SOUNDTRACK_WAITERS_SQL.into(), body.clone()),
        ])
        .await?;
        let rows = self
            .queue_sql(OBSERVE_SOUNDTRACK_PUBLICATION_SQL.into(), body, false, true)
            .await?;
        Ok(!rows.is_empty())
    }

    async fn ai_subtitle_active_work(
        &self,
        user_id: i64,
        joining: Option<super::ai_subtitles::JoiningWork<'_>>,
        now_ms: i64,
    ) -> Result<i64, StoreError> {
        super::ai_subtitles::active_work(self, user_id, joining, now_ms).await
    }
    async fn ai_subtitle_intent(
        &self,
        user_id: i64,
        now_ms: i64,
        access: super::ai_subtitles::IntentAccess,
    ) -> Result<Option<super::ai_subtitles::Intent>, StoreError> {
        super::ai_subtitles::intent(self, user_id, now_ms, access).await
    }
    async fn ai_subtitle_viewer(
        &self,
        viewer: super::ai_subtitles::Viewer,
    ) -> Result<bool, StoreError> {
        super::ai_subtitles::viewer(self, viewer).await
    }
    async fn ai_subtitle_excluded_from_schedule(
        &self,
        source: super::subtitle_translation::SourceRevision,
    ) -> Result<bool, StoreError> {
        super::ai_subtitles::excluded_from_schedule(self, source).await
    }
    async fn delete_ai_subtitle_track(
        &self,
        source: super::subtitle_translation::SourceRevision,
        track_id: &str,
    ) -> Result<(), StoreError> {
        super::ai_subtitles::delete_track(self, source, track_id).await
    }
    async fn text_translation_request_receipt(
        &self,
        user_id: i64,
        request_id: &str,
        digest: &str,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        super::subtitle_text_translation::receipt(self, user_id, request_id, digest).await
    }

    async fn publish_text_translation_slice(
        &self,
        input: super::subtitle_text_translation::PublishTextSlice,
    ) -> Result<bool, StoreError> {
        super::subtitle_text_translation::publish(self, input).await
    }
    async fn read_text_translation_cues(
        &self,
        source: JobPayload,
    ) -> Result<Vec<super::subtitle_text_translation::TextTranslationCue>, StoreError> {
        super::subtitle_text_translation::read(self, &source).await
    }

    async fn next_translation_finish_core(
        &self,
        operation_id: &str,
        epoch: i64,
        now_ms: i64,
    ) -> Result<Option<(i64, i64)>, StoreError> {
        super::subtitle_translation_read::next_finish_core(self, operation_id, epoch, now_ms).await
    }
    async fn maintain_translation_cache(&self, now_ms: i64) -> Result<(), StoreError> {
        super::subtitle_translation_read::maintain(self, now_ms).await
    }
    async fn write_translation_settings(
        &self,
        request: super::subtitle_translation_settings::TranslationSettingsWrite,
    ) -> Result<serde_json::Value, StoreError> {
        super::subtitle_translation_settings::write(self, request).await
    }
    async fn read_subtitle_translation(
        &self,
        request: super::subtitle_translation_read::TranslationRead,
    ) -> Result<Vec<serde_json::Value>, StoreError> {
        super::subtitle_translation_read::read(self, request).await
    }
    async fn read_shared_captions(
        &self,
        request: super::shared_caption_read::GrantCaptionRead,
    ) -> Result<Vec<serde_json::Value>, StoreError> {
        super::shared_caption_read::read(self, request).await
    }
    async fn acquire_translation_lease(
        &self,
        request: super::subtitle_translation_read::AcquireTranslationLease,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        super::subtitle_translation_read::lease(self, request).await
    }
    async fn mutate_subtitle_translation(
        &self,
        request: super::subtitle_translation_mutation::TranslationMutation,
    ) -> Result<serde_json::Value, StoreError> {
        super::subtitle_translation_mutation::mutate(self, request).await
    }
    async fn bind_translation_source(
        &self,
        request: super::subtitle_translation_publication::BindTranslationSource,
    ) -> Result<bool, StoreError> {
        super::subtitle_translation_publication::bind(self, request).await
    }
    async fn publish_translation_segment(
        &self,
        request: super::subtitle_translation_publication::PublishTranslationSegment,
    ) -> Result<bool, StoreError> {
        super::subtitle_translation_publication::publish(self, request).await
    }
    async fn promote_translation_source(
        &self,
        request: super::subtitle_translation_publication::PromoteTranslationSource,
    ) -> Result<bool, StoreError> {
        super::subtitle_translation_publication::promote(self, request).await
    }
    async fn discard_provisional_translation_sources(
        &self,
        request: super::subtitle_translation_publication::DiscardProvisionalSources,
    ) -> Result<(), StoreError> {
        super::subtitle_translation_publication::discard_provisional(self, request).await
    }
    async fn confirm_translation_source(
        &self,
        request: super::subtitle_translation_publication::ConfirmTranslationSource,
    ) -> Result<bool, StoreError> {
        super::subtitle_translation_publication::confirm(self, request).await
    }

    async fn media_preparation_history(
        &self,
        file_id: i64,
    ) -> Result<serde_json::Value, StoreError> {
        let rows = self
            .queue_sql(
                MEDIA_PREPARATION_SQL.into(),
                encode(&serde_json::json!({"file_id":file_id}))?,
                false,
                false,
            )
            .await?;
        rows.first()
            .map(|row| decode(row))
            .transpose()
            .map(|row| row.unwrap_or(serde_json::Value::Null))
    }
    async fn join_analysis_viewer(
        &self,
        interest: AnalysisViewerInterest,
    ) -> Result<bool, StoreError> {
        // Until the ownership rebuild is installed, background demand shares
        // the session store's local-only admission bridge. Typed identities
        // must not turn structural validity into grant authority.
        if !identifier(&interest.analysis_request_id)
            || !identifier(&interest.target_node_id)
            || interest.requested_generation.is_empty()
            || interest.requested_generation.len() > 128
            || interest.pipeline_version.is_empty()
            || interest.pipeline_version.len() > 128
            || interest.video_identity.len() > 128
            || !interest.principal.local_user_id().is_some_and(|id| id > 0)
            || interest.playback_id.is_empty()
            || interest.playback_id.len() > 128
            || interest.now_ms < 0
            || interest.now_ms > i64::MAX - 604_800_000
        {
            return Err(invalid("invalid analysis viewer interest"));
        }
        let mut body =
            serde_json::to_value(&interest).map_err(|error| invalid(&error.to_string()))?;
        body["user_id"] = interest.principal.local_user_id().into();
        body["owner_key"] = interest.principal.owner_key().into();
        body["consumer_id"] = interest.consumer_id().into();
        body["command_id"] = uuid::Uuid::new_v4().to_string().into();
        let rows = self
            .queue_sql(
                JOIN_ANALYSIS_VIEWER_SQL.to_owned(),
                encode(&body)?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }
    async fn copy_index_v3_head(
        &self,
        source_key: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Head>, StoreError> {
        super::copy_index_v3::read_head(self, source_key).await
    }
    async fn copy_index_v3_candidates(
        &self,
        node: &str,
        probes: &[super::CopyIndexV3Probe],
    ) -> Result<Vec<Vec<String>>, StoreError> {
        queue_method(
            "copy_index_v3_candidates",
            super::copy_index_v3::candidates(self, node, probes, true),
        )
        .await
    }
    async fn copy_index_v3_variant(
        &self,
        source_key: &str,
        node_id: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Variant>, StoreError> {
        queue_method(
            "copy_index_v3_variant",
            super::copy_index_v3::read_variant(self, source_key, node_id),
        )
        .await
    }
    async fn copy_index_v3_healthy_heads(
        &self,
        catalog_namespace: &str,
        source: &super::analysis_coordination::AnalysisCoordinationSource,
    ) -> Result<Vec<super::copy_index_v3::CopyIndexV3Head>, StoreError> {
        super::copy_index_v3::healthy_heads_for_file(self, catalog_namespace, source).await
    }
    async fn copy_index_v3_locations(
        &self,
        contract_key: &str,
        blob_sha256: &str,
    ) -> Result<Vec<super::copy_index_v3::CopyIndexV3Location>, StoreError> {
        super::copy_index_v3::list_locations(self, contract_key, blob_sha256).await
    }
    async fn put_copy_index_v3_location(
        &self,
        source_key: &str,
        location: super::copy_index_v3::CopyIndexV3Location,
    ) -> Result<bool, StoreError> {
        super::copy_index_v3::put_location(self, source_key, location).await
    }
    async fn forget_copy_index_v3_location(
        &self,
        contract_key: &str,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<bool, StoreError> {
        super::copy_index_v3::forget_location(self, contract_key, blob_sha256, node_id).await
    }
    async fn forget_copy_index_v3_blob_holder(
        &self,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<u64, StoreError> {
        super::copy_index_v3::forget_blob_holder(self, blob_sha256, node_id).await
    }
    async fn retire_stranded_analysis_coordination(
        &self,
        node_id: &str,
        created_before_ms: i64,
        now_ms: i64,
        keep: &[String],
    ) -> Result<u64, StoreError> {
        super::analysis_coordination::retire_stranded(
            self,
            node_id,
            created_before_ms,
            now_ms,
            keep,
        )
        .await
    }
    async fn retire_queued_analysis_coordination(
        &self,
        request_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::analysis_coordination::retire_queued(self, request_id, now_ms).await
    }
    async fn copy_index_v3_last_blob_holder(
        &self,
        blob_sha256: &str,
        node_id: &str,
    ) -> Result<bool, StoreError> {
        super::copy_index_v3::last_blob_holder(self, blob_sha256, node_id).await
    }
    async fn retire_analysis_coordination_claim(
        &self,
        claim: &super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::analysis_coordination::retire_claim(self, claim, now_ms).await
    }
    async fn renew_analysis_coordination(
        &self,
        claim: &super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
        lease_expires_ms: i64,
    ) -> Result<bool, StoreError> {
        super::analysis_coordination::renew_claim(self, claim, now_ms, lease_expires_ms).await
    }
    async fn analysis_phase_turn_is_over(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::reader_turns::play_slice_over(self, &phase.custody.custody_id, now_ms).await
    }
    async fn copy_index_v3_quarantine_code(
        &self,
        source_key: &str,
        head_epoch: i64,
        blob_sha256: &str,
    ) -> Result<Option<String>, StoreError> {
        super::copy_index_v3::quarantine_code(self, source_key, head_epoch, blob_sha256).await
    }
    async fn predecessor_analysis_coordination_with_prefix(
        &self,
        node_id: &str,
        created_before_ms: i64,
        id_prefix: &str,
    ) -> Result<Vec<super::analysis_coordination::AnalysisCoordination>, StoreError> {
        super::analysis_coordination::predecessor_with_prefix(
            self,
            node_id,
            created_before_ms,
            id_prefix,
        )
        .await
    }
    async fn ensure_copy_index_v3_head(
        &self,
        catalog_namespace: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<Option<super::copy_index_v3::CopyIndexV3Head>, StoreError> {
        super::copy_index_v3::ensure_head(self, catalog_namespace, source, claim, now_ms).await
    }
    async fn quarantine_copy_index_v3_head(
        &self,
        request: QuarantineCopyIndexV3Head,
    ) -> Result<bool, StoreError> {
        super::copy_index_v3::quarantine_head(self, request).await
    }
    async fn record_copy_index_source_attestation(
        &self,
        phase: super::analysis_coordination::AnalysisPhysicalPhase,
        attestation: super::copy_index_v3::CopyIndexSourceAttestation,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::copy_index_v3::record_attestation(self, phase, attestation, now_ms).await
    }
    async fn copy_index_source_attestation(
        &self,
        origin_node_id: &str,
        file_id: i64,
        object_version: &str,
    ) -> Result<Option<super::copy_index_v3::CopyIndexSourceAttestation>, StoreError> {
        queue_method(
            "copy_index_source_attestation",
            super::copy_index_v3::source_attestation(self, origin_node_id, file_id, object_version),
        )
        .await
    }
    async fn establish_analysis_coordination(
        &self,
        request_id: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        now_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordination>, StoreError> {
        super::analysis_coordination::establish(self, request_id, source, now_ms).await
    }
    async fn analysis_coordination(
        &self,
        request_id: &str,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordination>, StoreError> {
        super::analysis_coordination::observe(self, request_id).await
    }
    async fn claim_analysis_coordination(
        &self,
        request_id: &str,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        node_id: &str,
        expected_fence: i64,
        now_ms: i64,
        expires_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisCoordinationClaim>, StoreError> {
        super::analysis_coordination::claim(
            self,
            request_id,
            source,
            node_id,
            expected_fence,
            now_ms,
            expires_ms,
        )
        .await
    }
    async fn begin_analysis_source_phase(
        &self,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        source: super::analysis_coordination::AnalysisCoordinationSource,
        expected_sequence: i64,
        now_ms: i64,
    ) -> Result<Option<super::analysis_coordination::AnalysisPhysicalPhase>, StoreError> {
        super::analysis_coordination::begin_phase(self, claim, source, expected_sequence, now_ms)
            .await
    }
    async fn finish_analysis_source_phase(
        &self,
        phase: super::analysis_coordination::AnalysisPhysicalPhase,
    ) -> Result<bool, StoreError> {
        super::analysis_coordination::finish_phase(self, phase).await
    }
    async fn analysis_source_phase_current(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::analysis_coordination::phase_current(self, phase, now_ms).await
    }
    async fn join_artifact_viewer(
        &self,
        interest: ArtifactViewerInterest,
    ) -> Result<bool, StoreError> {
        // See join_analysis_viewer: sharing admission requires the migrated
        // session ownership and current source grant, not just a viewer key.
        if !digest(&interest.cache_key)
            || interest.file_id <= 0
            || !identifier(&interest.target_node_id)
            || !interest.principal.local_user_id().is_some_and(|id| id > 0)
            || interest.playback_id.is_empty()
            || interest.playback_id.len() > 128
            || interest.now_ms < 0
            || interest.now_ms > i64::MAX - 604_800_000
        {
            return Err(invalid("invalid artifact viewer interest"));
        }
        let mut body =
            serde_json::to_value(&interest).map_err(|error| invalid(&error.to_string()))?;
        body["user_id"] = interest.principal.local_user_id().into();
        body["owner_key"] = interest.principal.owner_key().into();
        body["consumer_id"] = interest.consumer_id().into();
        body["command_id"] = uuid::Uuid::new_v4().to_string().into();
        let rows = self
            .queue_sql(
                JOIN_ARTIFACT_VIEWER_SQL.to_owned(),
                encode(&body)?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }
    async fn analysis_preparation_observation(
        &self,
        request_id: &str,
        now_ms: i64,
    ) -> Result<Option<AnalysisPreparationObservation>, StoreError> {
        if !identifier(request_id) || now_ms < 0 {
            return Err(invalid("invalid analysis preparation observation"));
        }
        // Advisory: a claimed request is judged on its owner's node.
        let capacity = super::fragment_index_cluster::analysis_source_capacity_clause(
            "json_extract($1, '$.now_ms')",
            "analysis_requests.owner_node_id",
        );
        let viewer = super::fragment_index_cluster::analysis_live_viewer_clause(
            "json_extract($1, '$.now_ms')",
        );
        // The target's view: another node is reading the film, or keeps it
        // between two turns at it.
        let film_being_read = format!(
            "({} OR {})",
            super::fragment_index_cluster::analysis_film_being_read_sql(
                "json_extract($1, '$.now_ms')",
            ),
            super::fragment_index_cluster::analysis_film_part_read_elsewhere_sql(
                "json_extract($1, '$.now_ms')",
                "analysis_requests.target_node_id",
            )
        );
        let statement = format!(
            r#"
SELECT json_object(
  'has_live_viewer', CASE WHEN {viewer} THEN json('true') ELSE json('false') END,
  'shared_io_eligible', CASE WHEN {capacity} THEN json('true') ELSE json('false') END,
  'film_being_read', CASE WHEN {film_being_read} THEN json('true') ELSE json('false') END,
  'artifact_job_id', (SELECT waiter.job_id FROM background_job_waiters waiter
      WHERE waiter.request_scope = 'analysis' AND waiter.request_id = analysis_requests.request_id),
  'artifact_state', (SELECT job.state FROM background_jobs job JOIN background_job_waiters waiter
      ON waiter.job_id = job.id WHERE waiter.request_scope = 'analysis'
        AND waiter.request_id = analysis_requests.request_id),
  'hydration_job_id', (SELECT delivery.job_id FROM background_job_waiters delivery
      WHERE delivery.consumer_kind = 'background_delivery'
        AND delivery.target_node_id = analysis_requests.target_node_id
        AND delivery.consumer_ref = (SELECT waiter.job_id FROM background_job_waiters waiter
            WHERE waiter.request_scope = 'analysis' AND waiter.request_id = analysis_requests.request_id)
      ORDER BY delivery.updated_at_ms DESC LIMIT 1),
  'hydration_state', (SELECT hydrate.state FROM background_jobs hydrate
      JOIN background_job_waiters delivery ON delivery.job_id = hydrate.id
      WHERE delivery.consumer_kind = 'background_delivery'
        AND delivery.target_node_id = analysis_requests.target_node_id
        AND delivery.consumer_ref = (SELECT waiter.job_id FROM background_job_waiters waiter
            WHERE waiter.request_scope = 'analysis' AND waiter.request_id = analysis_requests.request_id)
      ORDER BY delivery.updated_at_ms DESC LIMIT 1),
  'local_available', CASE WHEN EXISTS (SELECT 1 FROM cluster_fragment_index_locations location
      WHERE location.cache_key = analysis_requests.result_cache_key
        AND location.node_id = analysis_requests.target_node_id)
      THEN json('true') ELSE json('false') END) AS result_json
FROM analysis_requests WHERE request_id = json_extract($1, '$.request_id')
LIMIT 1
"#
        );
        self.queue_sql(
            statement,
            encode(&serde_json::json!({
                "request_id": request_id, "now_ms": now_ms,
            }))?,
            false,
            true,
        )
        .await?
        .first()
        .map(|row| decode(row))
        .transpose()
    }
    async fn embedding_for(
        &self,
        item_id: i64,
        content_digest: &str,
        model_digest: &str,
    ) -> Result<super::background_jobs_embeddings::EmbeddingLookup, StoreError> {
        super::background_jobs_embeddings::lookup(self, item_id, content_digest, model_digest).await
    }
    async fn write_subtitle_configuration(
        &self,
        request: super::background_jobs_transcription::SubtitleConfigurationWrite,
    ) -> Result<bool, StoreError> {
        super::background_jobs_transcription::write_configuration(self, request).await
    }
    async fn observe_subtitle_job(
        &self,
        request: super::background_jobs_transcription::ObserveSubtitleJob,
    ) -> Result<bool, StoreError> {
        super::background_jobs_transcription::observe(self, request).await
    }
    async fn publish_subtitle_model(
        &self,
        request: super::background_jobs_transcription::PublishSubtitleModel,
    ) -> Result<bool, StoreError> {
        super::background_jobs_transcription::publish_model(self, request).await
    }
    async fn subtitle_model_receipts(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_transcription::SubtitleModelReceipt>, StoreError> {
        super::background_jobs_transcription::model_receipts(self, node_id).await
    }
    async fn subtitle_engine_receipts(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_transcription::SubtitleEngineReceipt>, StoreError> {
        super::background_jobs_transcription::engine_receipts(self, node_id).await
    }
    async fn publish_transcription_job(
        &self,
        request: super::background_jobs_transcription::PublishTranscription,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_transcription::publish(self, request).await
    }
    async fn publish_embedding_job(
        &self,
        request: super::background_jobs_embeddings::PublishEmbeddingJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_embeddings::publish(self, request).await
    }
    async fn publish_probe_job(
        &self,
        request: super::background_jobs_probe::PublishProbeJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_probe::publish(self, request).await
    }
    async fn apply_probe_job(
        &self,
        request: super::background_jobs_probe::ApplyProbeJob,
    ) -> Result<bool, StoreError> {
        super::background_jobs_probe::apply(self, request).await
    }
    async fn dv_title_readiness(&self) -> Result<super::dv_title_jobs::TitleReadiness, StoreError> {
        super::dv_title_jobs::readiness(self).await
    }
    async fn put_dv_fel_verdict(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        verdict: &serde_json::Value,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::put_fel_verdict(self, file_id, source_size, source_mtime, verdict)
            .await
    }
    async fn request_dv_fel_variant(
        &self,
        file_id: i64,
        request: &crate::transcode::dv_fel_qualification::FelRecipeRequest,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::request_fel_variant(self, file_id, request).await
    }
    async fn attach_dv_title_viewer(
        &self,
        request: super::dv_title_jobs::TitleViewerRequest,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::attach_viewer(self, request).await
    }
    async fn dv_title_playback_demands(
        &self,
        after: i64,
        now_ms: i64,
        file_id: Option<i64>,
    ) -> Result<Vec<super::dv_title_jobs::TitleDemand>, StoreError> {
        super::dv_title_jobs::playback_demands(self, after, now_ms, file_id).await
    }
    async fn dv_title_can_preempt(
        &self,
        candidate_id: &str,
        current_id: &str,
        node: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::title_can_preempt(self, candidate_id, current_id, node, now_ms).await
    }
    async fn request_dv_fel_head(
        &self,
        request: super::dv_title_jobs::FelHeadRequest,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::request_fel_head(self, request).await
    }
    async fn retire_dv_fel_requalification(
        &self,
        node: &str,
        now_ms: i64,
        limit: u32,
    ) -> Result<usize, StoreError> {
        super::dv_title_jobs::retire_fel_requalification(self, Some(node), now_ms, limit).await
    }
    async fn dv_fel_verdict_counts(&self, identity: &str) -> Result<(u64, u64), StoreError> {
        super::dv_title_jobs::fel_verdict_counts(self, identity).await
    }
    async fn dv_fel_stale_titles(
        &self,
        identity: &str,
        scanner: &str,
        node: &str,
        now_ms: i64,
        limit: u32,
    ) -> Result<Vec<i64>, StoreError> {
        super::dv_title_jobs::stale_fel_titles(self, identity, scanner, node, now_ms, limit).await
    }
    async fn retire_obsolete_dv_fel(&self, limit: u32) -> Result<u64, StoreError> {
        super::dv_title_jobs::retire_obsolete_fel(self, limit).await
    }
    async fn reopen_stale_dv_m7_titles(
        &self,
        identity: &str,
        fit_version: &str,
        limit: u32,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError> {
        super::dv_title_jobs::reopen_stale_m7(self, identity, fit_version, limit, now_ms).await
    }
    async fn dv_m7_title_outcome(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_m7_outcomes::M7TitleOutcomeRecord>, StoreError> {
        super::dv_m7_outcomes::outcome(self, file_id).await
    }
    async fn clear_dv_m7_title_outcomes(&self, item_id: i64) -> Result<u64, StoreError> {
        super::dv_m7_outcomes::clear_item(self, item_id).await
    }
    async fn dv_title_demands_through(
        &self,
        scanner: &str,
        generation: Option<i64>,
        work: Option<super::dv_title_jobs::TitleWork>,
        after: i64,
        through: i64,
        now_ms: i64,
    ) -> Result<Vec<super::dv_title_jobs::TitleDemand>, StoreError> {
        super::dv_title_jobs::demands(
            self, scanner, generation, work, after, through, now_ms, None,
        )
        .await
    }
    async fn dv_title_demand_for_file(
        &self,
        scanner: &str,
        generation: i64,
        file_id: i64,
        now_ms: i64,
    ) -> Result<Option<super::dv_title_jobs::TitleDemand>, StoreError> {
        Ok(super::dv_title_jobs::demands(
            self,
            scanner,
            Some(generation),
            None,
            0,
            i64::MAX,
            now_ms,
            Some(file_id),
        )
        .await?
        .pop())
    }
    async fn request_dv_title_prepare(
        &self,
        request: super::dv_title_jobs::PrepareTitleRequest,
    ) -> Result<super::dv_title_jobs::PrepareTitleOutcome, StoreError> {
        super::dv_title_jobs::request_prepare(self, request).await
    }
    async fn dv_title_prepared_files(
        &self,
        after: (i64, i64),
        now_ms: i64,
        limit: usize,
    ) -> Result<Vec<super::dv_title_jobs::PreparedTitle>, StoreError> {
        super::dv_title_jobs::prepared(self, after, now_ms, limit).await
    }
    async fn dv_title_prepare_until(
        &self,
        file_id: i64,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError> {
        super::dv_title_jobs::prepare_until(self, file_id, now_ms).await
    }
    async fn bind_dv_title_demand(
        &self,
        revision: i64,
        scanner: &str,
        generation: i64,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError> {
        super::dv_title_jobs::bind(
            self,
            revision,
            scanner,
            generation,
            super::dv_title_jobs::BindAdmission::Worker { now_ms },
        )
        .await
    }
    async fn carry_forward_dv_title_verdicts(
        &self,
        scanner: &str,
        generation: i64,
        predecessors: &[String],
    ) -> Result<u64, StoreError> {
        super::dv_title_jobs::carry_forward(self, scanner, generation, predecessors).await
    }
    async fn active_dv_levels_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError> {
        // Candidate selection only. A stale miss reaches the atomic enqueue/dedupe decision.
        let rows = self.queue_sql(format!("SELECT {JOB_JSON} AS result_json FROM background_jobs WHERE kind='dv_levels_scan' AND dedupe_key=$1 AND state IN ('queued','running','cancelling') LIMIT 1"), dedupe_key.to_owned(), false, false).await?;
        rows.first().map(|row| decode(row)).transpose()
    }
    async fn publish_dv_levels_job(
        &self,
        token: JobToken,
        record: &crate::scan::dv_levels::DvLevelsRecord,
        active_area: &crate::scan::dv_active_area::StoredOutcome,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::dv_levels_jobs::publish(self, token, record, active_area, now_ms).await
    }
    async fn dv_active_area(
        &self,
        file_id: i64,
    ) -> Result<Option<crate::scan::dv_active_area::StoredOutcome>, StoreError> {
        super::dv_active_area::outcome(self, file_id).await
    }
    async fn active_hdr10plus_generation_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError> {
        // Candidate selection only. A stale miss reaches the atomic enqueue/dedupe decision.
        let rows = self.queue_sql(format!("SELECT {JOB_JSON} AS result_json FROM background_jobs WHERE kind='hdr10plus_generation' AND dedupe_key=$1 AND state IN ('queued','running','cancelling') LIMIT 1"), dedupe_key.to_owned(), false, false).await?;
        rows.first().map(|row| decode(row)).transpose()
    }
    async fn publish_hdr10plus_generation_job(
        &self,
        token: JobToken,
        generation: &super::hdr10plus_generated::Hdr10PlusGeneration,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::hdr10plus_generation_jobs::publish(self, token, generation, now_ms).await
    }
    async fn hdr10plus_generation_counts(
        &self,
        version: &str,
    ) -> Result<Hdr10PlusGenerationCounts, StoreError> {
        let request = encode(&serde_json::json!({ "version": version }))?;
        let rows = self
            .queue_sql(
                super::hdr10plus_generation_jobs::COUNTS.to_owned(),
                request,
                false,
                false,
            )
            .await?;
        rows.first()
            .map(|row| {
                serde_json::from_str(row).map_err(|error| StoreError::Task(error.to_string()))
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }
    async fn active_audio_equivalence_job(
        &self,
        dedupe_key: &str,
    ) -> Result<Option<BackgroundJob>, StoreError> {
        // Candidate selection only. A stale miss reaches the atomic enqueue/dedupe decision.
        let rows = self.queue_sql(format!("SELECT {JOB_JSON} AS result_json FROM background_jobs WHERE kind='audio_equivalence_scan' AND dedupe_key=$1 AND state IN ('queued','running','cancelling') LIMIT 1"), dedupe_key.to_owned(), false, false).await?;
        rows.first().map(|row| decode(row)).transpose()
    }
    async fn publish_audio_equivalence_job(
        &self,
        token: JobToken,
        record: &crate::scan::audio_equivalence::AudioEquivalenceRecord,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::audio_equivalence_jobs::publish(self, token, record, now_ms).await
    }
    async fn publish_dv_title_job(
        &self,
        request: super::dv_title_jobs::PublishTitleJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::dv_title_jobs::publish(self, request).await
    }
    async fn record_dv_m7_receipt(
        &self,
        request: super::dv_m7_receipts::RecordM7Receipt,
    ) -> Result<bool, StoreError> {
        super::dv_m7_receipts::record(self, request).await
    }

    async fn record_dv_m7_title_facts(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        stats: &crate::scan::dv_title::DvTitleStats,
    ) -> Result<bool, StoreError> {
        super::dv_m7_attempts::record_title_facts(self, authority, stats).await
    }

    async fn anchor_dv_m7_candidate(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        plan: super::dv_m7_attempts::M7CandidatePlan,
    ) -> Result<super::dv_m7_attempts::M7CandidateAnchor, StoreError> {
        super::dv_m7_attempts::anchor(self, authority, plan).await
    }

    async fn legacy_m7_rate_stop(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        fit_table: [u8; 32],
    ) -> Result<Option<super::dv_m7_attempts::M7LegacyRateStop>, StoreError> {
        super::dv_m7_attempts::legacy_rate_stop(self, authority, fit_table).await
    }
    async fn supersede_m7_rate_stop(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        legacy: &super::dv_m7_attempts::M7LegacyRateStop,
        fit_table: [u8; 32],
        plan: super::dv_m7_attempts::M7CandidatePlan,
    ) -> Result<super::dv_m7_attempts::M7CandidateAnchor, StoreError> {
        super::dv_m7_attempts::supersede(self, authority, legacy, fit_table, plan).await
    }
    async fn dv_m7_candidate_slots(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
    ) -> Result<Option<super::dv_m7_attempts::M7CandidateLedger>, StoreError> {
        super::dv_m7_attempts::lookup(self, authority).await
    }

    async fn reserve_dv_m7_candidate_slot(
        &self,
        authority: &super::dv_m7_attempts::M7CandidateAuthority,
        intent: super::dv_m7_attempts::M7CandidateIntent,
    ) -> Result<super::dv_m7_attempts::M7CandidateReservation, StoreError> {
        super::dv_m7_attempts::reserve(self, authority, intent).await
    }

    async fn dv_m7_receipt(
        &self,
        binding: &crate::transcode::dv_m7_receipt::M7Binding,
        source_probe: &crate::transcode::dv_m7_receipt::M7SourceProbe,
    ) -> Result<Option<crate::transcode::dv_m7_receipt::M7Receipt>, StoreError> {
        super::dv_m7_receipts::lookup(self, binding, source_probe).await
    }

    async fn publish_dv_title_from_analysis(
        &self,
        output: super::dv_title_jobs::AnalysisTitleOutput,
    ) -> Result<super::dv_title_jobs::AnalysisTitleOutcome, StoreError> {
        super::dv_title_jobs::publish_from_analysis(self, output).await
    }
    async fn dv_refit_demands(
        &self,
        helper: &str,
        fit_version: &str,
        include_all: bool,
        walk: super::dv_refit_jobs::RefitWalk,
        limit: u32,
    ) -> Result<Vec<super::dv_refit_jobs::RefitDemand>, StoreError> {
        super::dv_refit_jobs::demands(self, helper, fit_version, include_all, walk, limit).await
    }
    async fn publish_dv_refit_job(
        &self,
        request: super::dv_refit_jobs::PublishRefitJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::dv_refit_jobs::publish(self, request).await
    }
    async fn dv_refit_curves(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_refit_jobs::RefitCurveTable>, StoreError> {
        super::dv_refit_jobs::curves(self, file_id).await
    }
    async fn dv_refit_title(
        &self,
        file_id: i64,
    ) -> Result<Option<super::dv_refit_jobs::RefitTitle>, StoreError> {
        super::dv_refit_jobs::title(self, file_id).await
    }
    async fn dv_refit_curves_by_digest(
        &self,
        file_id: i64,
        curve_digest: &str,
    ) -> Result<Option<super::dv_refit_jobs::RefitCurveTable>, StoreError> {
        super::dv_refit_jobs::curves_by_digest(self, file_id, curve_digest).await
    }
    async fn rebind_dv_refit(
        &self,
        request: super::dv_refit_jobs::RebindRefit,
    ) -> Result<(), StoreError> {
        super::dv_refit_jobs::rebind(self, request).await
    }
    async fn prune_dv_refit(&self, now_ms: i64) -> Result<(), StoreError> {
        super::dv_refit_jobs::prune(self, now_ms).await
    }
    async fn dv_refit_progress(&self) -> Result<super::dv_refit_jobs::RefitProgress, StoreError> {
        super::dv_refit_jobs::progress(self).await
    }
    async fn probe_can_preempt_title(
        &self,
        probe_id: &str,
        title_id: &str,
        node: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        super::dv_title_jobs::probe_can_preempt(self, probe_id, title_id, node, now).await
    }
    async fn transcode_verification_candidates(
        &self,
        node_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<super::background_jobs_integrity::TranscodeVerificationCandidate>, StoreError>
    {
        super::background_jobs_integrity::transcode_candidates(self, node_id, artifact_key).await
    }
    async fn artwork_verification_candidates(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_artwork::ArtworkLocation>, StoreError> {
        super::background_jobs_integrity::artwork_candidates(self, node_id).await
    }
    async fn verify_artwork_job(
        &self,
        request: super::background_jobs_integrity::VerifyArtwork,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_integrity::verify_artwork(self, request).await
    }
    async fn verify_transcode_job(
        &self,
        request: super::background_jobs_integrity::VerifyTranscode,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_integrity::verify_transcode(self, request).await
    }
    async fn artifact_repairs(
        &self,
        pending_only: bool,
    ) -> Result<Vec<super::background_jobs_integrity::ArtifactRepair>, StoreError> {
        super::background_jobs_integrity::repairs(self, pending_only).await
    }
    async fn enqueue_artifact_repair(
        &self,
        repair: super::background_jobs_integrity::ArtifactRepair,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_integrity::enqueue_repair(self, repair, now_ms).await
    }
    async fn sync_predictions(
        &self,
        request: super::background_jobs_predictions::SyncPredictions,
    ) -> Result<(), StoreError> {
        super::background_jobs_predictions::sync(self, request).await
    }
    async fn pending_predictions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::NewAnalysisRequest>, StoreError> {
        super::background_jobs_predictions::pending(self, now_ms).await
    }
    async fn preparation_demands(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_preparation::PreparationDemand>, StoreError> {
        super::background_jobs_preparation::demands(self, now_ms).await
    }
    async fn hot_artifacts(
        &self,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_preparation::HotArtifact>, StoreError> {
        super::background_jobs_preparation::hot_artifacts(self, now_ms).await
    }
    async fn transcode_copy_sources(
        &self,
        artifact_key: &str,
    ) -> Result<Vec<super::background_jobs_transcode::TranscodeCopySource>, StoreError> {
        super::background_jobs_transcode::sources(self, artifact_key).await
    }
    async fn artwork_variant(
        &self,
        artifact_key: &str,
    ) -> Result<Option<super::background_jobs_artwork::ArtworkLocation>, StoreError> {
        super::background_jobs_artwork::canonical(self, artifact_key).await
    }
    async fn enqueue_artwork_demand(
        &self,
        spec: super::background_jobs_artwork::ArtworkVariantSpec,
        node_id: &str,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_artwork::enqueue(self, spec, node_id, now_ms).await
    }
    async fn artwork_locations(
        &self,
        artifact_key: &str,
        now_ms: i64,
    ) -> Result<Vec<super::background_jobs_artwork::ArtworkLocation>, StoreError> {
        super::background_jobs_artwork::locations(self, artifact_key, now_ms).await
    }
    async fn publish_artwork_job(
        &self,
        request: super::background_jobs_artwork::PublishArtworkJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::background_jobs_artwork::publish(self, request).await
    }

    async fn subtitle_job_intents(&self, limit: usize) -> Result<Vec<String>, StoreError> {
        super::background_jobs_subtitle::intents(self, limit).await
    }
    async fn enqueue_subtitle_job(
        &self,
        request: super::AnalysisRequest,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_subtitle::enqueue(self, request, now_ms).await
    }
    async fn write_subtitle_job(
        &self,
        request: super::background_jobs_subtitle::WriteSubtitleJob,
    ) -> Result<bool, StoreError> {
        super::background_jobs_subtitle::write(self, request).await
    }

    async fn update_provider_budget(
        &self,
        request: super::background_jobs_provider::ProviderBudgetRequest,
    ) -> Result<super::background_jobs_provider::ProviderBudgetOutcome, StoreError> {
        super::background_jobs_provider::update(self, request).await
    }
    async fn storage_domains(
        &self,
    ) -> Result<Vec<super::background_jobs_resources::StorageDomainMapping>, StoreError> {
        super::background_jobs_resources::list(self).await
    }
    async fn save_storage_domains(
        &self,
        mappings: Vec<super::background_jobs_resources::StorageDomainMapping>,
        saved_by: Option<i64>,
        now_ms: i64,
    ) -> Result<Option<i64>, StoreError> {
        super::storage_domain_pending_api::save(self, mappings, saved_by, now_ms).await
    }
    async fn apply_pending_storage_domains(
        &self,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::StorageDomainApply, StoreError> {
        super::storage_domain_pending_api::apply(self, now_ms).await
    }
    async fn storage_domain_state(
        &self,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::StorageDomainState, StoreError> {
        super::storage_domain_pending_api::state(self, now_ms).await
    }
    async fn advertise_library_turn(
        &self,
        job_id: &str,
        revision: i64,
        node: &str,
        roots: &[std::path::PathBuf],
        capacity: LibraryTurnCapacity,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_job_turns::advertise(
            self, job_id, revision, node, roots, capacity, now_ms,
        )
        .await
    }
    async fn enqueue_library_work(
        &self,
        request: NewLibraryWork,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_library::enqueue(self, request).await
    }
    async fn offer_library_work(
        &self,
        request: NewLibraryWork,
        interval_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_library::offer(self, request, interval_ms).await
    }
    async fn library_work_requests(
        &self,
        query: LibraryWorkQuery,
    ) -> Result<Vec<LibraryWorkRecord>, StoreError> {
        super::background_jobs_library::list(self, query).await
    }
    async fn complete_library_work(
        &self,
        request: CompleteLibraryWork,
    ) -> Result<bool, StoreError> {
        super::background_jobs_library::complete(self, request).await
    }
    async fn enqueue_library_work_v2(
        &self,
        request: NewLibraryWork,
        seed: super::scan_request_v2::ScanRequestV2Seed,
    ) -> Result<EnqueueOutcome, StoreError> {
        super::background_jobs_library::enqueue_with(self, request, Some(seed), None).await
    }
    async fn scan_request_v2(
        &self,
        request_id: &str,
    ) -> Result<Option<super::scan_request_v2::ScanRequestV2>, StoreError> {
        super::scan_request_v2::get(self, request_id).await
    }
    async fn scan_request_by_key(
        &self,
        key_hash: &str,
        request_key: &str,
    ) -> Result<Option<String>, StoreError> {
        super::scan_request_v2::by_key(self, key_hash, request_key).await
    }
    async fn set_scan_request_waiting_on(
        &self,
        request_id: &str,
        waiting_on: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::scan_request_v2::set_waiting_on(self, request_id, waiting_on, now_ms).await
    }
    async fn set_library_job_waiting_on(
        &self,
        job_id: &str,
        waiting_on: &str,
        now_ms: i64,
    ) -> Result<u64, StoreError> {
        super::scan_request_v2::set_job_waiting_on(self, job_id, waiting_on, now_ms).await
    }
    async fn set_scan_request_files(
        &self,
        request_id: &str,
        files: &[super::scan_request_v2::PlacedReport],
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::scan_request_v2::set_files(self, request_id, files, now_ms).await
    }

    async fn bind_library_job(&self, request: BindLibraryJob) -> Result<bool, StoreError> {
        super::background_jobs_domain::bind(self, request).await
    }
    async fn bind_transcode_job_recipe(
        &self,
        token: JobToken,
        recipe_hash: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_offline::bind_recipe(self, token, recipe_hash, now_ms).await
    }
    async fn join_offline_job(
        &self,
        request: JoinOfflineJob,
    ) -> Result<Option<EnqueueOutcome>, StoreError> {
        super::background_jobs_offline::join(self, request).await
    }
    async fn import_legacy_jobs(&self, now_ms: i64) -> Result<bool, StoreError> {
        super::background_jobs_migration::import_page(self, now_ms).await
    }
    async fn job_migration_status(&self) -> Result<JobMigrationStatus, StoreError> {
        let rows = self
            .queue_sql(
                super::background_jobs_migration::STATUS_SQL.into(),
                "{}".into(),
                false,
                true,
            )
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("missing queue migration status"))?,
        )
    }

    async fn enqueue_fragment_job(
        &self,
        input: EnqueueFragmentJob,
    ) -> Result<EnqueueOutcome, StoreError> {
        let (request, logical_key) = super::background_jobs_fragment_admission::prepare(&input)?;
        let mut body = enqueue_body(self, &request).await?;
        let mut domain = input.job;
        if input.repair {
            domain.priority = "normal".into();
            domain.trigger = "background".into();
        }
        body["fragment_domain"] =
            serde_json::to_value(domain).map_err(|error| invalid(&error.to_string()))?;
        body["logical_key"] = logical_key.into();
        body["fragment_repair"] = input.repair.into();
        if let Some(analysis) = input.analysis_request {
            body["analysis_request"] =
                serde_json::to_value(analysis).map_err(|error| invalid(&error.to_string()))?;
        }
        let rows = self
            .queue_sql(ENQUEUE_SQL.into(), encode(&body)?, true, true)
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("fragment admission returned no verdict"))?,
        )
    }

    async fn job_waiters(&self, query: WaiterQuery) -> Result<WaiterPage, StoreError> {
        if uuid::Uuid::parse_str(&query.job_id).is_err()
            || query.limit == 0
            || query.limit > MAX_PAGE_SIZE
            || query
                .after
                .as_ref()
                .is_some_and(|after| !identifier(&after.scope) || !identifier(&after.request_id))
        {
            return Err(invalid("invalid job waiter page"));
        }
        let rows = self
            .queue_sql(WAITERS_SQL.into(), encode(&query)?, false, false)
            .await?;
        let mut waiters: Vec<JobWaiter> = rows
            .iter()
            .map(|row| decode(row))
            .collect::<Result<_, _>>()?;
        let more = waiters.len() > query.limit;
        waiters.truncate(query.limit);
        let next = if more {
            waiters.last().map(|waiter| WaiterCursor {
                scope: waiter.scope.clone(),
                request_id: waiter.request_id.clone(),
            })
        } else {
            None
        };
        Ok(WaiterPage { waiters, next })
    }

    async fn enqueue_delivery(
        &self,
        intent: DeliveryIntent,
        now_ms: i64,
    ) -> Result<EnqueueOutcome, StoreError> {
        if uuid::Uuid::parse_str(&intent.job_id).is_err()
            || !(intent
                .artifact_key
                .strip_prefix("fragment:")
                .or_else(|| intent.artifact_key.strip_prefix("artwork:"))
                .is_some_and(digest)
                || super::background_jobs_transcode::parse_key(&intent.artifact_key).is_some())
        {
            return Err(invalid("invalid background delivery intent"));
        }
        let (payload, request_digest) = super::background_jobs_delivery::hydration_identity(
            &intent.artifact_key,
            &intent.target_node_id,
        )?;
        let request = EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: format!("hydrate:{request_digest}"),
            priority: intent.priority,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: format!("delivery:{}", intent.job_id),
                request_id: intent.target_node_id.clone(),
                request_digest,
                consumer_kind: "background_delivery".into(),
                consumer_ref: intent.job_id.clone(),
                target_node_id: Some(intent.target_node_id),
                deadline_ms: None,
                retain_identity: false,
            },
        };
        request.validate()?;
        let mut body = enqueue_body(self, &request).await?;
        body["delivery_parent"] = intent.job_id.into();
        let rows = self
            .queue_sql(ENQUEUE_SQL.into(), encode(&body)?, true, true)
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("delivery admission returned no verdict"))?,
        )
    }

    async fn delivery_intents(&self, now_ms: i64) -> Result<Vec<DeliveryIntent>, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid delivery scheduling time"));
        }
        let rows = self
            .queue_sql(
                DELIVERIES_SQL.into(),
                encode(&serde_json::json!({"now_ms": now_ms}))?,
                false,
                false,
            )
            .await?;
        rows.iter().map(|row| decode(row)).collect()
    }

    async fn background_job(&self, id: &str) -> Result<Option<BackgroundJob>, StoreError> {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(invalid("invalid background job id"));
        }
        let rows = self.queue_sql(format!("SELECT {JOB_JSON} AS result_json FROM background_jobs WHERE id = json_extract($1, '$.id')"),
            encode(&serde_json::json!({"id": id}))?, false, true).await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn prioritize_enhancement_job(&self, id: &str, now_ms: i64) -> Result<bool, StoreError> {
        if uuid::Uuid::parse_str(id).is_err() || now_ms < 0 {
            return Err(invalid("invalid enhancement priority request"));
        }
        if !self.enhancement_admin_priority_schema_ready().await? {
            return Ok(false);
        }
        let rows = self
            .queue_sql(
                FRONT_JOB_SQL.into(),
                encode(&serde_json::json!({"id": id, "now_ms": now_ms,
                    "kinds": ["dv_title_scan", "dv_refit"]}))?,
                true,
                true,
            )
            .await?;
        if rows.is_empty() {
            Ok(self.enhancement_job_priority(id).await? == Some(true))
        } else {
            Ok(true)
        }
    }

    async fn front_background_job(
        &self,
        id: &str,
        now_ms: i64,
    ) -> Result<FrontOutcome, StoreError> {
        if uuid::Uuid::parse_str(id).is_err() || now_ms < 0 {
            return Err(invalid("invalid front-of-queue request"));
        }
        if !self.enhancement_admin_priority_schema_ready().await? {
            return Ok(FrontOutcome::Unavailable);
        }
        let rows = self
            .queue_sql(
                FRONT_JOB_SQL.into(),
                encode(&serde_json::json!({"id": id, "now_ms": now_ms}))?,
                true,
                true,
            )
            .await?;
        if !rows.is_empty() {
            return Ok(FrontOutcome::Fronted);
        }
        // Already at the front: still a success while the job is queued.
        let queued = self
            .background_job(id)
            .await?
            .is_some_and(|job| job.state == JobState::Queued);
        Ok(
            if queued && self.enhancement_job_priority(id).await? == Some(true) {
                FrontOutcome::Fronted
            } else {
                FrontOutcome::NotQueued
            },
        )
    }

    async fn pin_background_job(
        &self,
        id: &str,
        node_id: Option<&str>,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if uuid::Uuid::parse_str(id).is_err()
            || node_id.is_some_and(|node| !identifier(node))
            || now_ms < 0
        {
            return Err(invalid("invalid job placement request"));
        }
        Ok(!self
            .queue_sql(
                PIN_JOB_SQL.into(),
                encode(&serde_json::json!({"id": id, "node_id": node_id, "now_ms": now_ms}))?,
                true,
                true,
            )
            .await?
            .is_empty())
    }

    async fn job_overview(
        &self,
        now_ms: i64,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<JobOverviewObservation, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid queue observation time"));
        }
        let body = encode(&serde_json::json!({
            "now_ms": now_ms,
            "failed_after_ms": now_ms - JOB_CAUSE_WINDOW_MS,
            "finished_after_ms": now_ms - JOB_FINISHED_WINDOW_MS,
            "pace_after_ms": now_ms - JOB_PACE_WINDOW_MS,
            "churn_after_ms": now_ms - JOB_CHURN_WINDOW_MS,
            "node_limit": 128,
            "cause_limit": 128,
            "live_engines": live_engines.map(|live| &live.engines),
            "scan_jobs": SCAN_TOTALS_JOBS,
        }))?;
        let kinds = self
            .queue_sql(kind_queue_sql(), body.clone(), false, false)
            .await?;
        let attempts = self
            .queue_sql(ATTEMPT_WINDOW_SQL.into(), body.clone(), false, false)
            .await?;
        let mut attempts = attempts
            .iter()
            .map(|row| decode::<KindAttemptWindow>(row))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(scans) = attempts
            .iter_mut()
            .find(|row| row.kind == "library_scan" && row.succeeded > 0)
        {
            scans.scan = self
                .queue_sql(SCAN_TOTALS_SQL.into(), body.clone(), false, false)
                .await?
                .first()
                .map(|row| decode(row))
                .transpose()?;
        }
        let mut causes = self
            .queue_sql(causes_sql(), body.clone(), false, false)
            .await?;
        causes.extend(
            self.queue_sql(request_causes_sql(), body.clone(), false, false)
                .await?,
        );
        let nodes = self
            .queue_sql(NODE_JOB_COUNTS_SQL.into(), body, false, false)
            .await?;
        Ok(JobOverviewObservation {
            nodes: nodes
                .iter()
                .map(|row| decode(row))
                .collect::<Result<_, _>>()?,
            kinds: kinds
                .iter()
                .map(|row| decode(row))
                .collect::<Result<_, _>>()?,
            attempts,
            causes: causes
                .iter()
                .map(|row| decode(row))
                .collect::<Result<_, _>>()?,
        })
    }

    async fn list_job_rows(&self, query: JobListQuery) -> Result<JobListPage, StoreError> {
        let bounded = |value: &Option<String>, max: usize| {
            value
                .as_ref()
                .is_some_and(|value| value.is_empty() || value.len() > max)
        };
        if query.limit == 0
            || query.limit > MAX_PAGE_SIZE
            || query.offset > 1_000_000
            || query.now_ms < 0
            || query.node_id.as_ref().is_some_and(|node| !identifier(node))
            || bounded(&query.group, 32)
            || bounded(&query.q, 128)
            || bounded(&query.by, 64)
            || bounded(&query.error_code, 64)
        {
            return Err(invalid("invalid background job list query"));
        }
        let front = if self.enhancement_admin_priority_schema_ready().await? {
            "EXISTS (SELECT 1 FROM background_job_admin_priorities fronted WHERE fronted.job_id = job.id)"
        } else {
            "0"
        };
        #[derive(Deserialize)]
        struct Row {
            #[serde(flatten)]
            row: JobListRow,
            total: i64,
        }
        let mut rows = self
            .queue_sql(
                job_list_sql(
                    query.state,
                    front,
                    query.without_live_retry || query.without_superseded,
                ),
                encode(&query)?,
                false,
                false,
            )
            .await?
            .iter()
            .map(|row| decode::<Row>(row))
            .collect::<Result<Vec<_>, _>>()?;
        let total = rows.first().map_or(0, |row| row.total);
        let more = rows.len() > query.limit;
        rows.truncate(query.limit);
        Ok(JobListPage {
            total,
            next_offset: more.then_some(query.offset + query.limit),
            rows: rows.into_iter().map(|row| row.row).collect(),
        })
    }

    async fn latest_job_run(&self, job_id: &str) -> Result<Option<JobRetry>, StoreError> {
        if uuid::Uuid::parse_str(job_id).is_err() {
            return Err(invalid("invalid background job id"));
        }
        self.queue_sql(
            latest_run_sql(),
            encode(&serde_json::json!({"id": job_id}))?,
            false,
            false,
        )
        .await?
        .first()
        .map(|row| decode(row))
        .transpose()
    }

    async fn analysis_request_failures(
        &self,
        code: &str,
        node_id: Option<&str>,
        after: Option<RequestFailure>,
        limit: usize,
        live_engines: Option<&super::LiveAnalysisEngines>,
    ) -> Result<Vec<RequestFailure>, StoreError> {
        if code.is_empty()
            || code.len() > 64
            || node_id.is_some_and(|node| !identifier(node))
            || limit == 0
            || limit > MAX_PAGE_SIZE
        {
            return Err(invalid("invalid analysis failure page"));
        }
        self.queue_sql(
            request_failures_page_sql(),
            encode(&serde_json::json!({
                "code": code, "node_id": node_id, "after": after, "limit": limit,
                "live_engines": live_engines.map(|live| &live.engines),
            }))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn enhancement_job_priority(&self, id: &str) -> Result<Option<bool>, StoreError> {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(invalid("invalid enhancement job id"));
        }
        if !self.enhancement_admin_priority_schema_ready().await? {
            return Ok(None);
        }
        let rows = self.queue_sql(
            "SELECT 'true' AS result_json FROM background_job_admin_priorities WHERE job_id=json_extract($1,'$.id')".into(),
            encode(&serde_json::json!({"id": id}))?, false, true,
        ).await?;
        Ok(Some(!rows.is_empty()))
    }

    async fn prioritized_enhancement_jobs(
        &self,
        node_id: &str,
        after_id: &str,
        now_ms: i64,
    ) -> Result<Vec<PrioritizedEnhancementJob>, StoreError> {
        if !identifier(node_id)
            || (!after_id.is_empty() && uuid::Uuid::parse_str(after_id).is_err())
            || now_ms < 0
        {
            return Err(invalid("invalid prioritized enhancement query"));
        }
        if !self.enhancement_admin_priority_schema_ready().await? {
            return Ok(Vec::new());
        }
        let rows = self.queue_sql(
            r#"SELECT json_object('id',j.id,'kind',j.kind,'file_id',json_extract(j.payload_json,'$.file_id')) AS result_json
               FROM background_job_admin_priorities p JOIN background_jobs j ON j.id=p.job_id
               WHERE p.job_id>json_extract($1,'$.after_id') AND j.state='queued'
                 AND j.kind IN ('dv_title_scan','dv_refit') AND j.payload_version=1
                 AND json_type(j.payload_json,'$.file_id')='integer' AND json_extract(j.payload_json,'$.file_id')>0
                 AND j.not_before_ms<=json_extract($1,'$.now_ms')
                 AND j.failed_attempts<j.attempt_limit
                 AND (j.retry_deadline_ms=0 OR j.retry_deadline_ms>json_extract($1,'$.now_ms'))
                 AND (j.target_node_id IS NULL OR j.target_node_id=json_extract($1,'$.node_id'))
                 AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=j.id
                   AND w.state='pending' AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract($1,'$.now_ms')))
               ORDER BY p.job_id LIMIT 8"#.into(),
            encode(&serde_json::json!({"node_id": node_id, "after_id": after_id, "now_ms": now_ms}))?,
            false, false,
        ).await?;
        rows.iter().map(|row| decode(row)).collect()
    }

    async fn encoded_output_publication(
        &self,
        claim_id: &str,
    ) -> Result<Option<EncodedOutputPublicationRecord>, StoreError> {
        if uuid::Uuid::parse_str(claim_id).is_err() {
            return Err(invalid("invalid encoded publication claim id"));
        }
        let rows = self.queue_sql(
            // The command row itself is transient (its trigger deletes it);
            // the encoded publication record keeps the first positive one.
            "SELECT json_object('request', json(request_json), 'result', json(result_json)) AS result_json FROM encoded_output_publications WHERE claim_id = json_extract($1, '$.claim_id')".into(),
            encode(&serde_json::json!({"claim_id": claim_id}))?, false, true,
        ).await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn background_staging_jobs(&self, node_id: &str) -> Result<Vec<String>, StoreError> {
        if !identifier(node_id) {
            return Err(invalid("invalid background staging node"));
        }
        let rows = self
            .queue_sql(
                "SELECT json_quote(id) AS result_json FROM background_jobs job
            WHERE (kind = 'transcode_prepare' OR (kind = 'artifact_hydrate'
                AND json_extract(payload_json, '$.artifact_key') LIKE 'transcode:%'))
            AND state IN ('queued','running','cancelling')
            AND ((job.fence = 0 AND json_extract(job.checkpoint_json, '$.staging_node_id') = json_extract($1, '$.node_id'))
                OR EXISTS (SELECT 1 FROM background_job_attempts attempt WHERE attempt.job_id = job.id
                AND attempt.fence = job.fence AND attempt.owner_node_id = json_extract($1, '$.node_id')))
            ORDER BY id LIMIT 4097"
                    .into(),
                encode(&serde_json::json!({"node_id": node_id}))?,
                false,
                true,
            )
            .await?;
        if rows.len() > MAX_ACTIVE_JOBS {
            return Err(invalid("background staging inventory exceeds active bound"));
        }
        rows.iter().map(|row| decode(row)).collect()
    }

    async fn publish_copy_index_v3(
        &self,
        request: PublishCopyIndexV3,
    ) -> Result<JobPublishOutcome, StoreError> {
        super::copy_index_v3::publish(self, request).await
    }

    async fn publish_fragment_job(
        &self,
        request: PublishFragmentJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        request.token.validate()?;
        let artifact = &request.artifact;
        if request.now_ms < 0
            || artifact.file_id <= 0
            || artifact.source_size < 0
            || artifact.bytes <= 0
            || artifact.bytes > super::MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES as i64
            || artifact.built_at_ms < 0
            || !identifier(&artifact.built_by_node_id)
            || !digest(&artifact.cache_key)
            || !digest(&artifact.source_sha256)
            || !digest(&artifact.pipeline_sha256)
            || !digest(&artifact.blob_sha256)
        {
            return Err(invalid("invalid fragment job publication"));
        }
        let logical_key = super::cluster_fragment_index_key(
            artifact.file_id,
            artifact.source_size,
            artifact.source_mtime,
            &artifact.source_sha256,
            &artifact.pipeline_sha256,
        )
        .ok_or_else(|| invalid("invalid fragment source identity"))?;
        use sha2::{Digest, Sha256};
        let publication_digest = hex::encode(Sha256::digest(encode(&request.artifact)?.as_bytes()));
        let mut body =
            serde_json::to_value(request).map_err(|error| invalid(&error.to_string()))?;
        body["logical_key"] = logical_key.into();
        body["publication_digest"] = publication_digest.into();
        let rows = self
            .queue_sql(PUBLISH_FRAGMENT_SQL.into(), encode(&body)?, true, true)
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("fragment publication returned no verdict"))?,
        )
    }

    async fn publish_transcode_job(
        &self,
        request: PublishTranscodeJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        request.token.validate()?;
        let output = &request.output;
        let relative = std::path::Path::new(&output.relative_dir);
        if request.now_ms < 0
            || !digest(&output.recipe_hash)
            || !digest(&output.manifest_digest)
            || output.recipe_version <= 0
            || output.bytes < 0
            || output
                .expected_previous_bytes
                .is_some_and(|previous| previous < 0 || output.bytes < previous)
            || output.relative_dir.is_empty()
            || output.relative_dir.len() > 512
            || output.relative_dir.contains(':')
            || output
                .relative_dir
                .bytes()
                .any(|byte| byte.is_ascii_control())
            || output.relative_dir.contains('\\')
            || output.relative_dir.contains('\0')
            || !relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err(invalid("invalid background transcode publication"));
        }
        let rows = self
            .queue_sql(
                PUBLISH_TRANSCODE_SQL.to_owned(),
                encode(&request)?,
                true,
                true,
            )
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("background publication returned no verdict"))?,
        )
    }

    async fn publish_copy_output_job(
        &self,
        request: PublishCopyOutputJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        request.token.validate()?;
        if request.now_ms < 0
            || !request.intent.valid()
            || uuid::Uuid::parse_str(&request.output.artifact_id).is_err()
            || !digest(&request.output.output_identity)
            || !identifier(&request.output.source_object_version)
            || request.output.wire_bytes <= 0
            || request.output.duration_micros <= 0
            || request.output.average_bps == 0
            || (request.output.wire_bytes > 0
                && request.output.duration_micros > 0
                && u128::from(request.output.average_bps)
                    != (request.output.wire_bytes as u128 * 8_000_000)
                        .div_ceil(request.output.duration_micros as u128))
            || request.output.peak_bps < request.output.average_bps
            || request.output.peak_bps > i64::MAX as u64
        {
            return Err(invalid("invalid completed copy publication"));
        }
        // Match the canonical Value encoding used by enqueue; field order is
        // not a second identity scheme for the closed logical tuple.
        let body = serde_json::to_value(request).map_err(|error| invalid(&error.to_string()))?;
        let rows = self
            .queue_sql(
                PUBLISH_COPY_OUTPUT_SQL.to_owned(),
                encode(&body)?,
                true,
                true,
            )
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("copy publication returned no verdict"))?,
        )
    }

    async fn publish_encoded_output_job(
        &self,
        request: PublishEncodedOutputJob,
    ) -> Result<JobPublishOutcome, StoreError> {
        request.token.validate()?;
        let output = &request.output;
        if request.now_ms < 0
            || !request.intent.valid()
            || uuid::Uuid::parse_str(&output.artifact_id).is_err()
            || !digest(&output.output_identity)
            || !identifier(&output.source_object_version)
            || output.wire_bytes <= 0
            || output.duration_micros <= 0
            || output.average_bps == 0
            || output.peak_bps < output.average_bps
            || output.peak_bps > i64::MAX as u64
            || (output.wire_bytes > 0
                && output.duration_micros > 0
                && u128::from(output.average_bps)
                    != (output.wire_bytes as u128 * 8_000_000)
                        .div_ceil(output.duration_micros as u128))
        {
            return Err(invalid("invalid completed encoded publication"));
        }
        let body = serde_json::to_value(request).map_err(|error| invalid(&error.to_string()))?;
        let rows = self
            .queue_sql(
                super::background_jobs_copy_output::encoded_publication_sql(),
                encode(&body)?,
                true,
                true,
            )
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("encoded publication returned no verdict"))?,
        )
    }

    async fn job_candidates(&self, query: CandidateQuery) -> Result<CandidatePage, StoreError> {
        if !identifier(&query.node_id)
            || query.kinds.is_empty()
            || query.kinds.len() > JOB_METRIC_KINDS.len()
            || query.now_ms < 0
            || query.limit == 0
            || query.limit > MAX_PAGE_SIZE
            || query.after.as_ref().is_some_and(|cursor| {
                cursor.priority > 3
                    || cursor.fairness_floor > 3
                    || cursor.scope_last_claim_ms < 0
                    || cursor.selected_at_ms < 0
                    || cursor.selected_at_ms > query.now_ms
            })
        {
            return Err(invalid("invalid background candidate query"));
        }
        let body = encode(&query)?;
        let front = self.enhancement_admin_priority_schema_ready().await?;
        // The admissible listing is this process's replica's own view, like
        // the claim verdict: SQLite (its own authority) and a client without
        // a replica list as they always did, and so does every caller that
        // did not ask for it.
        let admissible = if query.admissible_only {
            self.local_replica_sql(
                candidate_listing_sql(CANDIDATE_ADMISSION_SQL, front),
                body.clone(),
            )
            .await?
        } else {
            None
        };
        let rows = match admissible {
            Some(rows) => rows,
            None => {
                self.queue_sql(
                    candidate_listing_sql(CANDIDATE_BASE_SQL, front),
                    body,
                    false,
                    false,
                )
                .await?
            }
        };
        #[derive(Deserialize)]
        struct Candidate {
            job: BackgroundJob,
            scope_last_claim_ms: i64,
            selected_at_ms: i64,
            fairness_floor: u8,
            #[serde(default)]
            front: bool,
        }
        let mut candidates: Vec<Candidate> = rows
            .iter()
            .map(|row| decode(row))
            .collect::<Result<_, _>>()?;
        let more = candidates.len() > query.limit;
        candidates.truncate(query.limit);
        let next = more
            .then(|| {
                candidates.last().map(|candidate| CandidateCursor {
                    selected_at_ms: candidate.selected_at_ms,
                    front: candidate.front,
                    fairness_floor: candidate.fairness_floor,
                    scope_last_claim_ms: candidate.scope_last_claim_ms,
                    priority: candidate.job.priority,
                    created_at_ms: candidate.job.created_at_ms,
                    id: candidate.job.id.clone(),
                })
            })
            .flatten();
        Ok(CandidatePage {
            jobs: candidates
                .into_iter()
                .map(|candidate| candidate.job)
                .collect(),
            next,
        })
    }

    async fn cancel_waiter(
        &self,
        request: CancelWaiter,
    ) -> Result<Option<CancelWaiterOutcome>, StoreError> {
        if !identifier(&request.scope) || !identifier(&request.request_id) || request.now_ms < 0 {
            return Err(invalid("invalid background waiter cancellation"));
        }
        let rows = self
            .queue_sql(CANCEL_WAITER_SQL.to_owned(), encode(&request)?, true, true)
            .await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn maintain_jobs(&self, now_ms: i64) -> Result<bool, StoreError> {
        super::subtitle_text_translation::maintain(self, now_ms).await?;
        if now_ms < 0 {
            return Err(invalid("invalid background maintenance time"));
        }
        let command_id = uuid::Uuid::new_v4().to_string();
        let request = encode(&serde_json::json!({"now_ms": now_ms, "command_id": command_id}))?;
        let reconciled = super::background_jobs_subtitle::reconcile(self, &request).await?;
        // A removed node's stale-verdict sweep reopens hold their titles for
        // nobody; cancelling them settles each title again.
        let retired =
            super::dv_title_jobs::retire_fel_requalification(self, None, now_ms, 128).await? > 0;
        let reconciled = reconciled || retired;
        let refreshed = !self
            .queue_sql(
                REFRESH_ANALYSIS_VIEWERS_NEEDED.to_owned(),
                request.clone(),
                false,
                false,
            )
            .await?
            .is_empty();
        if refreshed {
            self.queue_sql(
                REFRESH_ANALYSIS_VIEWERS_SQL.to_owned(),
                request.clone(),
                true,
                true,
            )
            .await?;
        }
        if self
            .queue_sql(MAINTENANCE_NEEDED.to_owned(), request.clone(), false, false)
            .await?
            .is_empty()
        {
            return Ok(reconciled || refreshed);
        }
        let due = self
            .queue_sql(
                super::background_queue_upkeep::CANDIDATES_SQL.to_owned(),
                encode(&super::background_queue_upkeep::candidates_request(
                    &command_id,
                    now_ms,
                ))?,
                false,
                false,
            )
            .await?;
        let (command, request) = match due.into_iter().next() {
            Some(request) => (super::background_queue_upkeep::UPKEEP_SQL, request),
            None => {
                // Expected only until this replica has applied the install.
                tracing::warn!(
                    "queue maintenance command is not installed as committed; using the slower one"
                );
                (MAINTENANCE_SQL, request)
            }
        };
        self.queue_sql(command.to_owned(), request, true, true)
            .await?;
        Ok(true)
    }

    async fn renew_jobs(&self, request: RenewJobs) -> Result<Vec<RenewOutcome>, StoreError> {
        if request.tokens.is_empty()
            || request.tokens.len() > MAX_RENEW_BATCH
            || request.now_ms < 0
            || request.now_ms.checked_add(JOB_LEASE_MS).is_none()
        {
            return Err(invalid("invalid background renewal batch"));
        }
        let mut ids = std::collections::HashSet::new();
        for token in &request.tokens {
            token.validate()?;
            if !ids.insert(&token.job_id) {
                return Err(invalid("duplicate job in background renewal batch"));
            }
        }
        let rows = self
            .queue_sql(RENEW_SQL.to_owned(), encode(&request)?, true, true)
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("background renewal returned no verdict"))?,
        )
    }

    async fn fail_fragment_job(&self, request: FragmentJobFailure) -> Result<bool, StoreError> {
        request.token.validate()?;
        if request.now_ms < 0 {
            return Err(invalid("invalid index failure time"));
        }
        let Some(job) = self.background_job(&request.token.job_id).await? else {
            return Ok(false);
        };
        if job.token.as_ref() != Some(&request.token) || job.state != JobState::Running {
            return Ok(false);
        }
        let payload = job.supported_payload()?;
        if !matches!(payload, JobPayload::FragmentIndexBuild { .. })
            && !matches!(&payload, JobPayload::ArtifactHydrate { artifact_key, .. } if artifact_key.starts_with("fragment:"))
        {
            return Err(invalid("index retry policy used for another job kind"));
        }
        let attempt = job.failed_attempts + 1;
        let decision = crate::content_analysis::index_retry_decision(
            request.code,
            request.transient_allowlisted,
            attempt as u32,
            job.attempt_limit as u32,
            request.now_ms,
            job.retry_deadline_ms,
        );
        let mut diagnostic = request.diagnostic;
        diagnostic.version = 1;
        diagnostic.code = request.code.as_str().into();
        diagnostic.retryable = decision.retryable;
        diagnostic.claim_fence = request.token.fence;
        diagnostic.attempt = attempt;
        diagnostic.recorded_at_ms = request.now_ms;
        // Reserve room for the per-interest attempt/retry fields added inside
        // the transaction, without relaxing the 8 KiB diagnostic bound.
        let diagnostic = loop {
            let encoded = diagnostic.encode_bounded().map_err(StoreError::Task)?;
            if encoded.len() <= 8 * 1024 - 128 {
                break encoded;
            }
            if diagnostic.stderr_tail.is_empty() {
                return Err(invalid("index diagnostic exceeds its metadata reserve"));
            }
            diagnostic.stderr_tail.remove(0);
        };
        let terminal = if attempt >= job.attempt_limit {
            "attempt_limit"
        } else {
            decision
                .terminal_code
                .map(|code| code.as_str())
                .unwrap_or(request.code.as_str())
        };
        let settlement = if matches!(payload, JobPayload::FragmentIndexBuild { .. }) {
            JobSettlement::Retry {
                error_code: request.code.as_str().into(),
                not_before_ms: decision.next_attempt_at_ms,
            }
        } else if decision.retryable {
            JobSettlement::Retry {
                error_code: terminal.into(),
                not_before_ms: decision.next_attempt_at_ms,
            }
        } else {
            JobSettlement::Fail {
                error_code: terminal.into(),
            }
        };
        let mut body = serde_json::to_value(SettleJob {
            token: request.token,
            settlement,
            now_ms: request.now_ms,
        })
        .map_err(|error| invalid(&error.to_string()))?;
        body["retry_deadline_ms"] = decision.retry_deadline_ms.into();
        body["index_diagnostic_json"] = diagnostic.into();
        body["attempt_error"] = request.code.as_str().into();
        body["failure_policy"] = if request.code.automatically_retryable()
            || (matches!(
                request.code,
                crate::content_analysis::IndexFailureCode::IndexSourceIo
                    | crate::content_analysis::IndexFailureCode::IndexProcessFailed
            ) && request.transient_allowlisted)
        {
            "index_retry"
        } else {
            "terminal"
        }
        .into();
        let rows = self
            .queue_sql(
                format!("{SETTLE_SQL} RETURNING 'true' AS result_json"),
                encode(&body)?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn source_checkpoint_artifacts(&self, node_id: &str) -> Result<Vec<String>, StoreError> {
        if !identifier(node_id) {
            return Err(invalid("invalid checkpoint node"));
        }
        self.queue_sql(
            r#"SELECT json_quote(json_extract(checkpoint_json, '$.source_attestation.artifact')) AS result_json
            FROM background_jobs WHERE state IN ('queued','running','cancelling')
                AND json_extract(checkpoint_json, '$.source_attestation.node_id') = json_extract($1, '$.node_id')
                AND json_type(checkpoint_json, '$.source_attestation.artifact') = 'text'
            UNION
            SELECT json_quote(json_extract(reference.artifact_json, '$.source_attestation.artifact'))
            FROM analysis_source_checkpoints reference JOIN analysis_requests request USING(request_id)
            WHERE request.state IN ('queued','running') AND request.cancel_requested = 0
                AND reference.owner_node_id = json_extract($1, '$.node_id')
                AND json_type(reference.artifact_json, '$.source_attestation.artifact') = 'text'"#.into(),
            encode(&serde_json::json!({"node_id":node_id}))?, false, true,
        ).await?.iter().map(|row| decode(row)).collect()
    }

    async fn checkpoint_analysis_source(
        &self,
        request: super::fragment_index_cluster::AnalysisRequest,
        checkpoint: serde_json::Value,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if now_ms < 0
            || request.fence <= 0
            || !identifier(&request.owner_node_id)
            || encode(&checkpoint)?.len() > MAX_CHECKPOINT_BYTES
            || !checkpoint.is_object()
        {
            return Err(invalid("invalid analysis source checkpoint"));
        }
        let stands = super::fragment_index_cluster::analysis_recorded_place_stands_sql(
            "json_extract($1, '$.now_ms')",
        );
        let rows = self.queue_sql(
            format!(r#"INSERT INTO analysis_source_checkpoints(request_id, fence, owner_node_id, artifact_json)
            SELECT request_id, fence, owner_node_id,
                json_set(json_extract($1, '$.checkpoint'), '$.read_at_ms', json_extract($1, '$.now_ms'))
            FROM analysis_requests WHERE request_id = json_extract($1, '$.request.request_id')
                AND state = 'running' AND cancel_requested = 0
                AND fence = json_extract($1, '$.request.fence')
                AND owner_node_id = json_extract($1, '$.request.owner_node_id')
                AND requested_generation = json_extract($1, '$.request.requested_generation')
                AND lease_expires_ms > json_extract($1, '$.now_ms')
            ON CONFLICT(request_id) DO UPDATE SET
                fence=CASE WHEN {stands} THEN analysis_source_checkpoints.fence ELSE excluded.fence END,
                owner_node_id=CASE WHEN {stands} THEN analysis_source_checkpoints.owner_node_id ELSE excluded.owner_node_id END,
                artifact_json=CASE WHEN {stands} THEN analysis_source_checkpoints.artifact_json ELSE excluded.artifact_json END
            RETURNING 'true' AS result_json"#),
            encode(&serde_json::json!({"request":request,"checkpoint":checkpoint,"now_ms":now_ms}))?,
            true, true,
        ).await?;
        Ok(!rows.is_empty())
    }

    async fn checkpoint_job(
        &self,
        token: JobToken,
        checkpoint: serde_json::Value,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        token.validate()?;
        if now_ms < 0
            || encode(&checkpoint)?.len() > MAX_CHECKPOINT_BYTES
            || !checkpoint.is_object()
        {
            return Err(invalid("invalid background checkpoint"));
        }
        let rows = self.queue_sql(
            r#"UPDATE background_jobs SET checkpoint_json = json_patch(COALESCE(checkpoint_json, '{}'), json_extract($1, '$.checkpoint')),
                updated_at_ms = json_extract($1, '$.now_ms')
            WHERE id = json_extract($1, '$.token.job_id') AND state = 'running'
                AND owner_node_id = json_extract($1, '$.token.node_id')
                AND owner_boot_id = json_extract($1, '$.token.boot_id')
                AND claim_id = json_extract($1, '$.token.claim_id')
                AND fence = json_extract($1, '$.token.fence')
                AND revision = json_extract($1, '$.token.revision')
                AND lease_expires_ms > json_extract($1, '$.now_ms')
            RETURNING 'true' AS result_json"#.into(),
            encode(&serde_json::json!({"token":token,"checkpoint":checkpoint,"now_ms":now_ms}))?,
            true, true,
        ).await?;
        Ok(!rows.is_empty())
    }

    async fn settle_job(&self, request: SettleJob) -> Result<bool, StoreError> {
        request.token.validate()?;
        if request.now_ms < 0 {
            return Err(invalid("invalid settlement time"));
        }
        match &request.settlement {
            JobSettlement::Yield {
                error_code,
                checkpoint,
                not_before_ms,
            } => {
                if error_code
                    .as_ref()
                    .is_some_and(|code| !identifier(code) || code.len() > 64)
                    || *not_before_ms < request.now_ms
                    || checkpoint
                        .as_ref()
                        .map(encode)
                        .transpose()?
                        .is_some_and(|value| value.len() > MAX_CHECKPOINT_BYTES)
                {
                    return Err(invalid("invalid background checkpoint or yield time"));
                }
            }
            JobSettlement::Retry {
                error_code,
                not_before_ms,
            } => {
                if !identifier(error_code)
                    || error_code.len() > 64
                    || *not_before_ms < request.now_ms
                {
                    return Err(invalid("invalid background failure retry"));
                }
            }
            JobSettlement::Fail { error_code } | JobSettlement::Stop { error_code } => {
                if !identifier(error_code) || error_code.len() > 64 {
                    return Err(invalid("invalid background failure code"));
                }
            }
            JobSettlement::Cancel => {}
        }
        let rows = self
            .queue_sql(
                format!("{SETTLE_SQL} RETURNING 'true' AS result_json"),
                encode(&request)?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn cancel_job(&self, request: CancelJob) -> Result<Option<BackgroundJob>, StoreError> {
        if uuid::Uuid::parse_str(&request.job_id).is_err() || request.now_ms < 0 {
            return Err(invalid("invalid background cancellation"));
        }
        let rows = self.queue_sql(format!(
            "UPDATE background_jobs SET state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE 'cancelling' END,
                revision = revision + 1, updated_at_ms = json_extract($1, '$.now_ms')
              WHERE id = json_extract($1, '$.job_id') AND state IN ('queued','running')
                AND revision < 9223372036854775807
              RETURNING {JOB_JSON} AS result_json"
        ), encode(&request)?, true, true).await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn supersede_whole_file_subtitle_jobs(&self, now_ms: i64) -> Result<bool, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid subtitle job retirement timestamp"));
        }
        let candidates = self
            .queue_sql(
                "SELECT json_quote(id) AS result_json FROM background_jobs
                 WHERE state IN ('running','queued')
                   AND kind IN ('subtitle_transcribe','subtitle_transcribe_managed')
                   AND revision < 9223372036854775807
                 ORDER BY state DESC, not_before_ms, priority DESC, created_at_ms, id
                 LIMIT json_extract($1, '$.limit')"
                    .to_owned(),
                encode(&serde_json::json!({"limit":64}))?,
                false,
                false,
            )
            .await?;
        let ids: Vec<String> = candidates
            .iter()
            .map(|row| decode(row))
            .collect::<Result<_, _>>()?;
        if ids.is_empty() {
            return Ok(false);
        }
        // Running readers keep their cleanup tokens until the normal cancellation
        // path settles them. The write rechecks kind and state after selection.
        let rows = self
            .queue_sql(
                "UPDATE background_jobs
                 SET state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE 'cancelling' END,
                     revision = revision + 1,
                     updated_at_ms = MAX(updated_at_ms, json_extract($1, '$.now_ms')),
                     last_error_code = 'superseded'
                 WHERE id IN (SELECT value FROM json_each($1, '$.ids'))
                   AND state IN ('queued','running')
                   AND kind IN ('subtitle_transcribe','subtitle_transcribe_managed')
                   AND revision < 9223372036854775807
                 RETURNING 'true' AS result_json"
                    .to_owned(),
                encode(&serde_json::json!({"ids":ids,"now_ms":now_ms}))?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn refresh_output_job_catalog(
        &self,
        request: RefreshOutputJobCatalog,
    ) -> Result<bool, StoreError> {
        if uuid::Uuid::parse_str(&request.job_id).is_err()
            || request.now_ms < 0
            || request.dedupe_key.is_empty()
            || !matches!(
                request.payload,
                JobPayload::CopyOutputPrepare {
                    candidate_catalog: Some(_),
                    ..
                } | JobPayload::EncodedOutputPrepare {
                    candidate_catalog: Some(_),
                    ..
                }
            )
            || request.payload.validate().is_err()
        {
            return Err(invalid("invalid output catalog refresh"));
        }
        let rows = self
            .queue_sql(
                "UPDATE background_jobs SET payload_json = json_extract($1, '$.payload'),
                    revision = revision + 1, updated_at_ms = json_extract($1, '$.now_ms')
                 WHERE id = json_extract($1, '$.job_id') AND state = 'queued'
                   AND kind IN ('copy_output_prepare','encoded_output_prepare')
                   AND kind = json_extract($1, '$.payload.kind') AND payload_version = 1
                   AND dedupe_key = json_extract($1, '$.dedupe_key')
                   AND revision < 9223372036854775807
                   AND payload_json != json_extract($1, '$.payload')
                   AND json_remove(payload_json, '$.candidate_catalog')
                     = json_remove(json_extract($1, '$.payload'), '$.candidate_catalog')
                   AND checkpoint_json IS NULL
                   AND NOT EXISTS (SELECT 1 FROM background_job_attempts
                        WHERE job_id = background_jobs.id)
                 RETURNING 'true' AS result_json"
                    .to_owned(),
                // Through a `Value`, as `enqueue_body` is: the stored payload
                // text has its keys in that order, and the statement compares
                // payload text.
                encode(
                    &serde_json::to_value(&request)
                        .map_err(|_| invalid("invalid output catalog refresh"))?,
                )?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn cancel_unshared_output_job(&self, request: CancelJob) -> Result<bool, StoreError> {
        if uuid::Uuid::parse_str(&request.job_id).is_err() || request.now_ms < 0 {
            return Err(invalid("invalid background cancellation"));
        }
        let rows = self
            .queue_sql(
                "UPDATE background_jobs SET state = 'cancelled', revision = revision + 1,
                    updated_at_ms = json_extract($1, '$.now_ms')
                 WHERE id = json_extract($1, '$.job_id') AND state = 'queued'
                   AND kind IN ('copy_output_prepare','encoded_output_prepare')
                   AND revision < 9223372036854775807
                   AND (SELECT COUNT(*) FROM background_job_waiters
                        WHERE job_id = background_jobs.id) = 1
                 RETURNING 'true' AS result_json"
                    .to_owned(),
                encode(&request)?,
                true,
                true,
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn enqueue_job(&self, request: EnqueueJob) -> Result<EnqueueOutcome, StoreError> {
        request.validate()?;
        let rows = self
            .queue_sql(
                ENQUEUE_SQL.to_owned(),
                encode(&enqueue_body(self, &request).await?)?,
                true,
                true,
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| invalid("background admission returned no verdict"))?;
        decode(row)
    }

    async fn enqueue_continuation(
        &self,
        request: EnqueueJob,
        parent: &str,
    ) -> Result<EnqueueOutcome, StoreError> {
        request.validate()?;
        if !identifier(parent) {
            return Err(invalid("invalid continuation parent"));
        }
        let mut body = enqueue_body(self, &request).await?;
        body["continuation_of"] = parent.into();
        let rows = self
            .queue_sql(ENQUEUE_SQL.to_owned(), encode(&body)?, true, true)
            .await?;
        decode(
            rows.first()
                .ok_or_else(|| invalid("continuation admission returned no verdict"))?,
        )
    }

    async fn retry_background_job(
        &self,
        job_id: &str,
        request_id: &str,
        user_id: i64,
        now_ms: i64,
        target_node_id: Option<&str>,
    ) -> Result<Option<EnqueueOutcome>, StoreError> {
        use sha2::{Digest, Sha256};
        if uuid::Uuid::parse_str(job_id).is_err()
            || uuid::Uuid::parse_str(request_id).is_err()
            || user_id <= 0
            || target_node_id.is_some_and(|node| !identifier(node))
        {
            return Err(invalid("invalid administrator retry identity"));
        }
        let Some(original) = self.background_job(job_id).await? else {
            return Ok(None);
        };
        if !matches!(original.state, JobState::Failed | JobState::Cancelled) {
            return Ok(Some(EnqueueOutcome::Conflict));
        }
        let payload = original.supported_payload()?;
        if !matches!(
            payload,
            JobPayload::TranscodePrepare { .. }
                | JobPayload::ArtifactHydrate { .. }
                | JobPayload::DvRefit { .. }
        ) {
            return Err(invalid("retry requires a domain generation adapter"));
        }
        let target = match &payload {
            JobPayload::ArtifactHydrate { target_node_id, .. } => Some(target_node_id.clone()),
            _ => None,
        };
        // Only the node the payload names could use the copy. Once it is
        // removed a retry would be cancelled unrun (`node_removed`).
        if let Some(node) = &target {
            let removed = self
                .queue_sql(
                    "SELECT 'true' AS result_json FROM settings
                     WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id')"
                        .to_owned(),
                    encode(&serde_json::json!({ "node_id": node }))?,
                    false,
                    true,
                )
                .await?;
            if !removed.is_empty() {
                return Ok(Some(EnqueueOutcome::DomainTerminal));
            }
        }
        let request = EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload,
            dedupe_key: original.dedupe_key,
            priority: 2,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: format!("user:{user_id}"),
                request_id: request_id.into(),
                request_digest: hex::encode(Sha256::digest(format!("background-retry:{job_id}"))),
                consumer_kind: "admin_retry".into(),
                consumer_ref: job_id.into(),
                target_node_id: target,
                deadline_ms: Some(now_ms.saturating_add(24 * 60 * 60 * 1000)),
                retain_identity: false,
            },
        };
        request.validate()?;
        if target_node_id.is_some() && request.payload.target_node_id().is_some() {
            return Err(invalid("this job runs where its payload names"));
        }
        let mut body = enqueue_body(self, &request).await?;
        body["retry_of"] = job_id.into();
        if target_node_id.is_some() {
            // A pinned retry is admitted held: a job this enqueue creates is
            // not claimable until the pin below releases it, so no node can
            // take it unpinned in between. The hold is bounded; should the
            // pin never land, the job runs unpinned rather than stranding.
            body["not_before_ms"] = now_ms.saturating_add(PINNED_RETRY_HOLD_MS).into();
        }
        // The ordinary admission: its verdict carries the specific refusal
        // (source changed, queue full, ...) and a replay's original answer.
        let rows = self
            .queue_sql(ENQUEUE_SQL.into(), encode(&body)?, true, true)
            .await?;
        let outcome: EnqueueOutcome = decode(
            rows.first()
                .ok_or_else(|| invalid("missing retry verdict"))?,
        )?;
        let Some(node_id) = target_node_id else {
            return Ok(Some(outcome));
        };
        // Pin only the job this enqueue created. A retry that joined an
        // existing job (discovery's, a viewer's) leaves its placement alone,
        // and a replay of the same request, whose fresh `request.id` names no
        // job, never re-pins what an administrator may have moved since.
        if let EnqueueOutcome::Accepted { job_id, .. } = &outcome {
            if *job_id == request.id {
                self.queue_sql(
                    PIN_ENQUEUED_JOB_SQL.to_owned(),
                    encode(&serde_json::json!({"scope": request.request.scope,
                        "request_id": request.request.request_id, "id": request.id,
                        "node_id": node_id, "now_ms": now_ms}))?,
                    true,
                    true,
                )
                .await?;
            }
        }
        Ok(Some(outcome))
    }

    async fn enqueue_job_fenced(
        &self,
        mut request: EnqueueJob,
        lease: crate::cluster::coordination::Lease,
        replacement: crate::cluster::coordination::Lease,
    ) -> Result<EnqueueOutcome, StoreError> {
        request.now_ms = crate::cluster::coordination::unix_ms()?;
        request.validate()?;
        if lease.resource != replacement.resource
            || lease.owner_node_id != replacement.owner_node_id
            || lease.fence != replacement.fence
            || lease.fence == 0
            || lease.fence > i64::MAX as u64
            || lease.revision == 0
            || lease.revision >= i64::MAX as u64
            || replacement.revision != lease.revision + 1
            || replacement.expires_at_unix_ms <= lease.expires_at_unix_ms
        {
            return Err(invalid("invalid background producer lease replacement"));
        }
        // A completed automatic receipt is immutable, but its bytes may later
        // be evicted. Only the latest *successful* computation can authorize
        // another automatic interest; failure/cancellation never resets a budget.
        #[derive(Deserialize)]
        struct RepairPredecessor {
            id: String,
            created_at_ms: i64,
        }
        let cache_repair_of = if request.request.scope == "automatic:transcode"
            && matches!(request.payload, JobPayload::TranscodePrepare { .. })
        {
            self.queue_sql(
                CACHE_REPAIR_PREDECESSOR_SQL.into(),
                encode(&request)?,
                false,
                true,
            )
            .await?
            .first()
            .map(|row| decode::<RepairPredecessor>(row))
            .transpose()?
        } else {
            None
        };
        if let Some(parent) = &cache_repair_of {
            request.request.scope = "automatic:transcode-repair".into();
            request.request.request_id = parent.id.clone();
            request.request.consumer_kind = "transcode_cache_repair".into();
            request.request.consumer_ref = parent.id.clone();
            // Make the successor order deterministic even within one clock tick.
            request.now_ms = request.now_ms.max(parent.created_at_ms.saturating_add(1));
            request.validate()?;
            request.priority = 1;
        }
        let mut body = enqueue_body(self, &request).await?;
        if let Some(parent) = cache_repair_of {
            body["cache_repair_of"] = parent.id.into();
        }
        body["producer_lease"] =
            serde_json::to_value(&lease).map_err(|error| invalid(&error.to_string()))?;
        body["producer_replacement"] =
            serde_json::to_value(replacement).map_err(|error| invalid(&error.to_string()))?;
        let rows = self
            .queue_sql(ENQUEUE_SQL.to_owned(), encode(&body)?, true, true)
            .await?;
        let outcome: EnqueueOutcome = decode(
            rows.first()
                .ok_or_else(|| invalid("missing background admission verdict"))?,
        )?;
        if matches!(outcome, EnqueueOutcome::ProducerFenced) {
            return Err(StoreError::FenceRejected {
                resource: lease.resource,
                owner_node_id: lease.owner_node_id,
                fence: lease.fence,
            });
        }
        Ok(outcome)
    }

    async fn claim_artifact_job(&self, request: ClaimJob) -> Result<ClaimOutcome, StoreError> {
        if !request.kind.permits_artifact_execution() {
            return Err(invalid(
                "artifact workers cannot claim catalogue or provider work",
            ));
        }
        self.claim_job(request).await
    }

    async fn claim_job(&self, request: ClaimJob) -> Result<ClaimOutcome, StoreError> {
        Ok(claim_attempt(self, request).await?.outcome)
    }

    async fn claim_job_attempt(&self, request: ClaimJob) -> Result<ClaimAttempt, StoreError> {
        claim_attempt(self, request).await
    }

    async fn scans_behind_subtitles(
        &self,
        files: &[i64],
        node: &str,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError> {
        super::subtitle_translation_read::scans_behind_subtitles(self, files, node, now_ms).await
    }

    async fn claim_verdict(
        &self,
        job_id: &str,
        kind: JobKind,
        node_id: &str,
        now_ms: i64,
    ) -> Result<Option<ClaimVerdict>, StoreError> {
        if uuid::Uuid::parse_str(job_id).is_err() {
            return Err(invalid("invalid background job id"));
        }
        let Some(rows) = self
            .local_replica_sql(
                "SELECT CAST(revision AS TEXT) AS result_json FROM background_jobs WHERE id = json_extract($1, '$.id')"
                    .to_owned(),
                encode(&serde_json::json!({ "id": job_id }))?,
            )
            .await?
        else {
            return Ok(None);
        };
        let Some(revision) = rows.first().and_then(|row| row.parse::<i64>().ok()) else {
            return Ok(None);
        };
        let request = ClaimJob {
            job_id: job_id.to_owned(),
            expected_revision: revision,
            node_id: node_id.to_owned(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        };
        request.validate()?;
        Ok(local_claim_verdict(self, &encode(&request)?).await)
    }

    async fn want_reader_for_jobs(
        &self,
        jobs: &[String],
        node_id: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        if jobs.is_empty() {
            return Ok(false);
        }
        if jobs.len() > MAX_PAGE_SIZE
            || jobs.iter().any(|job| uuid::Uuid::parse_str(job).is_err())
            || !identifier(node_id)
            || now_ms < 0
        {
            return Err(invalid("invalid reader want"));
        }
        super::reader_turns::record(
            self,
            wanted_job_keys_sql(),
            &serde_json::json!({"jobs": jobs, "node_id": node_id, "now_ms": now_ms}),
            now_ms,
        )
        .await
    }

    async fn jobs_waiting_for_reader(
        &self,
        kind: JobKind,
        node_id: &str,
        now_ms: i64,
        after: &std::collections::BTreeMap<String, ReaderWaitCursor>,
    ) -> Result<Vec<ReaderWait>, StoreError> {
        if !identifier(node_id) || now_ms < 0 {
            return Err(invalid("invalid reader wait query"));
        }
        self.queue_sql(
            waiting_jobs_sql(),
            encode(&serde_json::json!({
                "kind": kind, "node_id": node_id, "now_ms": now_ms, "after": after,
            }))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn want_reader_for_analysis(
        &self,
        claimant: super::reader_turns::AnalysisClaimant,
    ) -> Result<bool, StoreError> {
        super::reader_turns::want_for_analysis(self, claimant).await
    }

    async fn want_reader_for_analysis_coordination(
        &self,
        claim: super::analysis_coordination::AnalysisCoordinationClaim,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::reader_turns::want_for_coordination(self, claim, now_ms).await
    }

    async fn reader_turn_is_over(&self, job_id: &str, now_ms: i64) -> Result<bool, StoreError> {
        super::reader_turns::slice_over(self, job_id, now_ms).await
    }

    async fn explain_job_claim(
        &self,
        request: ClaimJob,
    ) -> Result<Option<ClaimVerdict>, StoreError> {
        request.validate()?;
        let rows = self
            .queue_sql(CLAIM_VERDICT_SQL.into(), encode(&request)?, false, false)
            .await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn resolve_claim(&self, request: ResolveClaim) -> Result<ClaimResolution, StoreError> {
        if uuid::Uuid::parse_str(&request.job_id).is_err()
            || uuid::Uuid::parse_str(&request.claim_id).is_err()
            || uuid::Uuid::parse_str(&request.boot_id).is_err()
            || !identifier(&request.node_id)
            || request.now_ms < 0
            || request.fence.is_some_and(|fence| fence <= 0)
        {
            return Err(invalid("invalid background claim resolution"));
        }
        if request.fence.is_none()
            && (request.dispatched_at_ms < 0
                || request.now_ms < request.dispatched_at_ms
                || request.now_ms.saturating_sub(request.dispatched_at_ms)
                    >= CLAIM_RESOLUTION_WINDOW_MS)
        {
            return Ok(ClaimResolution::ExpiredOrPruned);
        }
        let rows = self.queue_sql(format!(
            "SELECT json_object('job', json({JOB_JSON}), 'resources_current', {CLAIM_RESOURCE_SNAPSHOT}) AS result_json FROM background_jobs WHERE id = json_extract($1, '$.job_id') AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || json_extract($1, '$.node_id'))
             AND EXISTS (SELECT 1 FROM background_job_attempts a WHERE a.job_id = background_jobs.id
               AND a.claim_id = json_extract($1, '$.claim_id')
               AND a.owner_node_id = json_extract($1, '$.node_id')
               AND a.owner_boot_id = json_extract($1, '$.boot_id')
               AND (json_extract($1, '$.fence') IS NULL OR a.fence = json_extract($1, '$.fence')))"
        ), encode(&request)?, false, true).await?;
        let Some(row) = rows.first() else {
            return Ok(ClaimResolution::ExpiredOrPruned);
        };
        let snapshot: ClaimSnapshot = decode(row)?;
        let job = snapshot.job;
        if job.state == JobState::Running && snapshot.resources_current != 1 {
            return Ok(ClaimResolution::LostOwnership);
        }
        if let Some(token) = job.token {
            if token.claim_id != request.claim_id
                || token.node_id != request.node_id
                || token.boot_id != request.boot_id
                || request.fence.is_some_and(|fence| fence != token.fence)
            {
                return Ok(ClaimResolution::LostOwnership);
            }
            if token.lease_expires_ms <= request.now_ms {
                return Ok(ClaimResolution::ExpiredOrPruned);
            }
            if job.state == JobState::Running
                && job.retry_deadline_ms > 0
                && job.retry_deadline_ms <= request.now_ms
            {
                return Ok(ClaimResolution::LostOwnership);
            }
            return match job.state {
                JobState::Running => Ok(ClaimResolution::Running { token }),
                JobState::Cancelling => Ok(ClaimResolution::CancelRequested {
                    cleanup_token: token,
                }),
                _ => Err(invalid("non-running job retained ownership")),
            };
        }
        // A terminal outcome belongs to this attempt only if no successor
        // fence has existed, including a successor that has already settled.
        let rows = self.queue_sql(
            "SELECT json_object('fence', fence) AS result_json FROM background_job_attempts
             WHERE job_id = json_extract($1, '$.job_id') AND claim_id = json_extract($1, '$.claim_id')".to_owned(),
            encode(&request)?, false, true,
        ).await?;
        let attempt_fence = rows
            .first()
            .map(|row| decode::<serde_json::Value>(row))
            .transpose()?
            .and_then(|value| value.get("fence").and_then(serde_json::Value::as_i64));
        if attempt_fence != Some(job.fence) {
            return Ok(ClaimResolution::LostOwnership);
        }
        Ok(ClaimResolution::Settled {
            state: job.state,
            result_ref: job.result_ref,
        })
    }

    async fn job_labels(&self, ids: &[String]) -> Result<Vec<JobLabel>, StoreError> {
        if ids.len() > MAX_PAGE_SIZE || ids.iter().any(|id| uuid::Uuid::parse_str(id).is_err()) {
            return Err(invalid("invalid job label page"));
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.queue_sql(
            LABELS_SQL.into(),
            encode(&serde_json::json!({"ids": ids}))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn job_counts(&self, now_ms: i64) -> Result<Vec<JobCount>, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid queue observation time"));
        }
        self.queue_sql(
            COUNTS_SQL.into(),
            encode(&serde_json::json!({
                "now_ms": now_ms,
                "manual_due_before_ms": now_ms - JOB_PROCESSING_WINDOW_MS,
            }))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn recent_job_completions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<NodeJobCompletions>, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid queue observation time"));
        }
        self.queue_sql(
            NODE_COMPLETIONS_SQL.into(),
            encode(&serde_json::json!({"after_ms": now_ms - JOB_PROCESSING_WINDOW_MS, "now_ms": now_ms}))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn source_io_holders(&self, now_ms: i64) -> Result<Vec<SourceIoHolder>, StoreError> {
        if now_ms < 0 {
            return Err(invalid("invalid queue observation time"));
        }
        self.queue_sql(
            super::background_jobs_observation::source_io_holders_sql(),
            encode(&serde_json::json!({"now_ms": now_ms}))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn register_foreground_source(
        &self,
        owner: super::background_jobs_resources::ForegroundSourceOwner,
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError> {
        queue_method(
            "register_foreground_source",
            super::background_jobs_resources::register_foreground(
                self,
                owner,
                now_ms,
                lease_expires_at_ms,
            ),
        )
        .await
    }
    async fn project_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
        projection: super::background_jobs_resources::ForegroundSourceProjection,
        now_ms: i64,
        lease_expires_at_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError> {
        super::background_jobs_resources::project_foreground(
            self,
            token,
            projection,
            now_ms,
            lease_expires_at_ms,
        )
        .await
    }
    async fn release_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::release_foreground(self, token, now_ms).await
    }
    async fn files_viewers_wait_for(
        &self,
        file_ids: Vec<i64>,
        now_ms: i64,
    ) -> Result<Vec<i64>, StoreError> {
        super::background_jobs_resources::files_viewers_wait_for(self, file_ids, now_ms).await
    }
    async fn foreground_source_pressure(
        &self,
        file_id: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::foreground_pressure(self, file_id, now_ms).await
    }
    async fn placement_source_pressure(
        &self,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::SourcePlacementPressure, StoreError> {
        super::background_jobs_resources::placement_source_pressure(
            self,
            file_id,
            source_size,
            source_mtime,
            now_ms,
        )
        .await
    }
    async fn list_foreground_source_owners(
        &self,
        node_id: &str,
    ) -> Result<Vec<super::background_jobs_resources::ForegroundSourceToken>, StoreError> {
        super::background_jobs_resources::foreground_owners(self, node_id).await
    }
    async fn resolve_foreground_source(
        &self,
        token: super::background_jobs_resources::ForegroundSourceToken,
    ) -> Result<Option<super::background_jobs_resources::ForegroundSourceToken>, StoreError> {
        super::background_jobs_resources::resolve_foreground(self, token).await
    }
    async fn reap_expired_source_leases(&self, now_ms: i64) -> Result<(), StoreError> {
        super::background_jobs_resources::reap_expired_source_leases(self, now_ms).await
    }
    async fn requeue_expired_running_jobs(&self, now_ms: i64) -> Result<(), StoreError> {
        requeue_expired_running_jobs(self, now_ms).await
    }
    async fn resolve_background_source_custody(
        &self,
        token: super::background_jobs_resources::BackgroundSourceCustodyToken,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceCustodyToken>, StoreError>
    {
        super::background_jobs_resources::resolve_background_custody(self, token).await
    }
    async fn register_background_source_custody(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<super::background_jobs_resources::BackgroundSourceRegistration, StoreError> {
        super::background_jobs_resources::register_background_typed(self, owner, now_ms).await
    }
    async fn claim_analysis_source_phase_service(
        &self,
        phase: &super::analysis_coordination::AnalysisPhysicalPhase,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceServiceGrant>, StoreError>
    {
        super::background_jobs_resources::claim_analysis_phase_service(self, phase, now_ms).await
    }
    async fn claim_background_source_service(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::BackgroundSourceServiceGrant>, StoreError>
    {
        super::background_jobs_resources::claim_background_service(self, owner, now_ms).await
    }
    async fn release_background_source_custody(
        &self,
        token: super::background_jobs_resources::BackgroundSourceCustodyToken,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::release_background_custody(self, token, now_ms).await
    }
    async fn close_read_attestation_source_lease(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::close_read_attestation_lease(self, owner, now_ms).await
    }
    async fn suspend_playback_analysis_interest(
        &self,
        receipt: super::background_jobs_resources::PlaybackAnalysisSuspension,
        now_ms: i64,
    ) -> Result<Option<super::background_jobs_resources::PlaybackAnalysisSuspension>, StoreError>
    {
        queue_method(
            "suspend_playback_analysis_interest",
            super::background_jobs_resources::suspend_analysis_interest(self, receipt, now_ms),
        )
        .await
    }
    async fn restore_playback_analysis_interest(
        &self,
        receipt: super::background_jobs_resources::PlaybackAnalysisSuspension,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::restore_analysis_interest(self, receipt, now_ms).await
    }
    async fn background_source_may_continue(
        &self,
        owner: super::background_jobs_resources::BackgroundSourceOwner,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::background_may_continue(self, owner, now_ms).await
    }
    async fn analysis_source_admission(
        &self,
        request_id: &str,
        owner_node_id: &str,
        fence: i64,
        now_ms: i64,
    ) -> Result<AnalysisSourceAdmission, StoreError> {
        if request_id.is_empty() || owner_node_id.is_empty() || fence <= 0 || now_ms < 0 {
            return Err(invalid("invalid analysis source admission"));
        }
        let rows = self
            .queue_sql(
                super::fragment_index_cluster::analysis_source_admission_sql(),
                encode(&serde_json::json!({
                    "request_id": request_id,
                    "owner_node_id": owner_node_id,
                    "fence": fence,
                    "now_ms": now_ms,
                }))?,
                false,
                true,
            )
            .await?;
        let verdict: String = rows
            .first()
            .map(|row| decode(row))
            .transpose()?
            .ok_or_else(|| invalid("missing analysis source admission"))?;
        Ok(AnalysisSourceAdmission::from_verdict(&verdict))
    }
    async fn analysis_completions_executed_by(
        &self,
        node_id: &str,
        since_ms: i64,
    ) -> Result<i64, StoreError> {
        if !identifier(node_id) || since_ms < 0 {
            return Err(invalid("invalid analysis completion query"));
        }
        let rows = self
            .queue_sql(
                "SELECT json(COUNT(*)) AS result_json FROM analysis_attempts attempt
                   JOIN analysis_requests request ON request.request_id = attempt.request_id
                    AND request.fence = attempt.claim_epoch
                  WHERE attempt.claim_node_id = json_extract($1, '$.node_id')
                    AND attempt.phase = 'published'
                    AND attempt.phase_updated_at_ms >= json_extract($1, '$.since_ms')
                    AND request.component = 'fragment_index' AND request.state = 'ready'"
                    .into(),
                encode(&serde_json::json!({"node_id": node_id, "since_ms": since_ms}))?,
                false,
                false,
            )
            .await?;
        rows.first()
            .map(|row| decode(row))
            .transpose()
            .map(|count| count.unwrap_or(0))
    }
    async fn pause_background_source(
        &self,
        token: JobToken,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::pause_background(self, token, now_ms).await
    }
    async fn resume_background_source(
        &self,
        token: JobToken,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        super::background_jobs_resources::resume_background(self, token, now_ms).await
    }
    async fn job_attempts(&self, job_id: &str) -> Result<Vec<JobAttemptObservation>, StoreError> {
        if uuid::Uuid::parse_str(job_id).is_err() {
            return Err(invalid("invalid job identity"));
        }
        self.queue_sql(
            ATTEMPTS_SQL.into(),
            encode(&serde_json::json!({"job_id": job_id}))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn list_jobs(&self, query: JobQuery) -> Result<JobPage, StoreError> {
        if query.limit == 0
            || query.limit > MAX_PAGE_SIZE
            || query.node_id.as_ref().is_some_and(|node| !identifier(node))
            || query
                .after_id
                .as_ref()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        {
            return Err(invalid("invalid background job page or cursor"));
        }
        let rows = self
            .queue_sql(
                format!(
                    "SELECT {JOB_JSON} AS result_json FROM background_jobs
              WHERE (json_extract($1, '$.state') IS NULL OR state = json_extract($1, '$.state'))
                AND (json_extract($1, '$.kind') IS NULL OR kind = json_extract($1, '$.kind'))
                AND (json_extract($1, '$.node_id') IS NULL
                     OR owner_node_id = json_extract($1, '$.node_id')
                     OR target_node_id = json_extract($1, '$.node_id'))
                AND (json_extract($1, '$.after_id') IS NULL OR id > json_extract($1, '$.after_id'))
              ORDER BY id LIMIT json_extract($1, '$.limit') + 1"
                ),
                encode(&query)?,
                false,
                false,
            )
            .await?;
        let mut jobs: Vec<BackgroundJob> = rows
            .iter()
            .map(|row| decode(row))
            .collect::<Result<_, _>>()?;
        let more = jobs.len() > query.limit;
        jobs.truncate(query.limit);
        let next_after_id = more
            .then(|| jobs.last().map(|job| job.id.clone()))
            .flatten();
        Ok(JobPage {
            jobs,
            next_after_id,
        })
    }

    async fn active_file_job(
        &self,
        kind: JobKind,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    ) -> Result<Option<BackgroundJob>, StoreError> {
        let rows = self
            .queue_sql(
                format!(
                    "SELECT {JOB_JSON} AS result_json FROM background_jobs
              WHERE kind = json_extract($1, '$.kind')
                AND json_extract(payload_json, '$.file_id') = json_extract($1, '$.file_id')
                AND json_extract(payload_json, '$.source_size') = json_extract($1, '$.source_size')
                AND json_extract(payload_json, '$.source_mtime') = json_extract($1, '$.source_mtime')
                AND state IN ('queued', 'running', 'cancelling')
              ORDER BY updated_at_ms DESC LIMIT 1"
                ),
                encode(&serde_json::json!({"kind": kind, "file_id": file_id,
                    "source_size": source_size, "source_mtime": source_mtime}))?,
                false,
                false,
            )
            .await?;
        rows.first().map(|row| decode(row)).transpose()
    }
}

/// File-scoped read paths; append-only migrations install these on both backends.
pub(crate) const PREPARATION_INDEX_SCHEMA: &str = "CREATE INDEX IF NOT EXISTS background_jobs_file_source ON background_jobs(kind, json_extract(payload_json, '$.file_id'), json_extract(payload_json, '$.source_size'), json_extract(payload_json, '$.source_mtime'), updated_at_ms DESC);";

/// Read-only projection shared by SQLite and Hiqlite. Holder rows advertise
/// copies; consumers still verify the bytes when they use them.
const MEDIA_PREPARATION_SQL: &str = r#"
SELECT json_object(
 'library_kind', l.kind,
 'metadata_at', CASE WHEN i.kind = 'episode' THEN grandparent.metadata_at
                     WHEN i.kind = 'season' THEN parent.metadata_at ELSE i.metadata_at END,
 'analysis', json((SELECT json_group_array(json_object(
   'id', r.request_id, 'component', r.component, 'state', r.state,
   'error', r.last_error_code, 'updated_at_ms', r.updated_at_ms))
   FROM (SELECT * FROM analysis_requests WHERE file_id = f.id
     AND source_size = f.size AND source_mtime = f.mtime
     ORDER BY updated_at_ms DESC, request_id DESC LIMIT 128) r)),
 'copies', (SELECT count(*) FROM background_transcode_artifacts a
   WHERE a.file_id = f.id AND a.source_size = f.size AND a.source_mtime = f.mtime
     AND EXISTS (SELECT 1 FROM transcode_cache_locations c
       WHERE c.recipe_hash = a.recipe_hash AND c.manifest_digest = a.manifest_digest
         AND c.complete = 1 AND c.storage_class = 'local' AND c.bytes > 0
         AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || c.node_id))),
 'versions', json((SELECT json_group_array(json_object(
   'state', j.state, 'updated_at_ms', j.updated_at_ms))
   FROM (SELECT state, updated_at_ms FROM background_jobs WHERE kind = 'transcode_prepare'
     AND json_extract(payload_json, '$.file_id') = +f.id
     AND json_extract(payload_json, '$.source_size') = +f.size
     AND json_extract(payload_json, '$.source_mtime') = +f.mtime
     ORDER BY updated_at_ms DESC LIMIT 128) j))
) AS result_json FROM files f JOIN items i ON i.id = f.item_id
JOIN libraries l ON l.id = i.library_id
LEFT JOIN items parent ON parent.id = i.parent_id
LEFT JOIN items grandparent ON grandparent.id = parent.parent_id
WHERE f.id = json_extract($1, '$.file_id')
"#;

#[cfg(test)]
mod principal_tests;

#[cfg(test)]
mod subtitle_admission_tests;
