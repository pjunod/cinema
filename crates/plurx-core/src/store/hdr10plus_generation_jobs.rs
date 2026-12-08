//! Publish a title's generated HDR10+ under its running job fence. Both
//! stores write the generated row, complete the job and settle its waiting
//! consumers atomically, so a job that lost its claim, or whose file was
//! replaced while it read, writes nothing.
use super::background_jobs::{encode, file_job_ownership_sql, JobToken, QueueSql};
use super::hdr10plus_generated::Hdr10PlusGeneration;
use crate::error::StoreError;

/// Current scans, verdicts and starved waits at a version, for the Activity
/// page. Fenced to each file's current identity, as readers are.
pub(super) const COUNTS: &str = "SELECT json_object(
  'scanned', (SELECT COUNT(*) FROM hdr10plus_generated_r1 g JOIN files f ON f.id=g.file_id
     AND f.size=g.size AND f.mtime=g.mtime WHERE g.version=json_extract($1,'$.version') AND g.failure IS NULL),
  'failed', (SELECT COUNT(*) FROM hdr10plus_generated_r1 g JOIN files f ON f.id=g.file_id
     AND f.size=g.size AND f.mtime=g.mtime WHERE g.version=json_extract($1,'$.version') AND g.failure IS NOT NULL),
  'waiting_on_storage', (SELECT COUNT(*) FROM background_jobs WHERE kind='hdr10plus_generation'
     AND state='queued' AND last_error_code='hdr10plus_storage_starved')
) AS result_json";

pub(super) async fn publish<T: QueueSql>(
    store: &T,
    token: JobToken,
    generation: &Hdr10PlusGeneration,
    now_ms: i64,
) -> Result<bool, StoreError> {
    token.validate()?;
    let reference = format!(
        "hdr10plus-generation:{}:{}",
        token.claim_id,
        if generation.digest.is_empty() {
            "failed"
        } else {
            generation.digest.as_str()
        }
    );
    let body = encode(&serde_json::json!({
        "token": token,
        "version": generation.version,
        "digest": generation.digest,
        "time_base": generation.time_base_text(),
        "shots": generation.shots_text()?,
        "failure": generation.failure,
        "reference": reference,
        "now_ms": now_ms,
    }))?;
    let owns = file_job_ownership_sql(
        "hdr10plus_generation",
        "$1",
        "json_extract(job.payload_json,'$.file_id')",
    );
    // Write the row first, under the running fence and the job's file
    // identity; the job completes only when that exact row is there.
    let graft = format!(
        "INSERT INTO hdr10plus_generated_r1(file_id, size, mtime, version, digest, time_base, shots, failure, updated_at)
        SELECT f.id, f.size, f.mtime, json_extract($1,'$.version'), json_extract($1,'$.digest'),
          json_extract($1,'$.time_base'), json_extract($1,'$.shots'), json_extract($1,'$.failure'),
          json_extract($1,'$.now_ms')
        FROM background_jobs job JOIN files f ON f.id=json_extract(job.payload_json,'$.file_id')
        WHERE job.id=json_extract($1,'$.token.job_id') AND {owns}
          AND json_extract(job.payload_json,'$.version')=json_extract($1,'$.version')
        ON CONFLICT(file_id) DO UPDATE SET size=excluded.size, mtime=excluded.mtime,
          version=excluded.version, digest=excluded.digest, time_base=excluded.time_base,
          shots=excluded.shots, failure=excluded.failure, updated_at=excluded.updated_at"
    );
    let finish = format!(
        "UPDATE background_jobs AS job SET state='succeeded',
        result_ref=json_extract($1,'$.reference'), owner_node_id=NULL, owner_boot_id=NULL,
        claim_id=NULL, lease_expires_ms=NULL, revision=revision+1, updated_at_ms=json_extract($1,'$.now_ms')
        WHERE id=json_extract($1,'$.token.job_id') AND {owns} AND EXISTS (
          SELECT 1 FROM hdr10plus_generated_r1 g JOIN files f ON f.id=g.file_id
          WHERE g.file_id=json_extract(job.payload_json,'$.file_id')
            AND g.size=f.size AND g.mtime=f.mtime
            AND g.version=json_extract($1,'$.version') AND g.digest=json_extract($1,'$.digest')
            AND g.updated_at=json_extract($1,'$.now_ms'))"
    );
    let succeeded = "id=json_extract($1,'$.token.job_id') AND state='succeeded'
      AND fence=json_extract($1,'$.token.fence') AND result_ref=json_extract($1,'$.reference')";
    let waiters = format!(
        "UPDATE background_job_waiters SET state='succeeded',
        result_ref=json_extract($1,'$.reference'),updated_at_ms=json_extract($1,'$.now_ms')
        WHERE job_id=json_extract($1,'$.token.job_id') AND state='pending'
          AND EXISTS (SELECT 1 FROM background_jobs WHERE {succeeded})"
    );
    store
        .queue_transaction(vec![
            (graft, body.clone()),
            (finish, body.clone()),
            (waiters, body.clone()),
        ])
        .await?;
    let rows = store
        .queue_sql(
            format!("SELECT 'true' AS result_json FROM background_jobs WHERE {succeeded}"),
            body,
            false,
            true,
        )
        .await?;
    Ok(!rows.is_empty())
}
