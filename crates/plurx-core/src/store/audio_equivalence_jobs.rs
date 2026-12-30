//! Publish the audio equivalence pass under its running job fence. Both
//! stores apply the probe-document graft, job completion and waiting
//! consumers atomically, as the Dolby Vision levels pass does.
use sha2::{Digest, Sha256};

use super::background_jobs::{encode, file_job_ownership_sql, JobToken, QueueSql};
use crate::{error::StoreError, scan::audio_equivalence::AudioEquivalenceRecord};

pub(super) async fn publish<T: QueueSql>(
    store: &T,
    token: JobToken,
    record: &AudioEquivalenceRecord,
    now_ms: i64,
) -> Result<bool, StoreError> {
    token.validate()?;
    let digest = hex::encode(Sha256::digest(encode(record)?.as_bytes()));
    let reference = format!("audio-equivalence:{}:{digest}", token.claim_id);
    let body = encode(&serde_json::json!({
        "token":token, "record":record, "reference":reference, "now_ms":now_ms,
    }))?;
    let owns = file_job_ownership_sql(
        "audio_equivalence_scan",
        "$1",
        "json_extract(job.payload_json,'$.file_id')",
    );
    let finish = format!("UPDATE background_jobs AS job SET state='succeeded',
        result_ref=json_extract($1,'$.reference'), owner_node_id=NULL, owner_boot_id=NULL,
        claim_id=NULL, lease_expires_ms=NULL, revision=revision+1, updated_at_ms=json_extract($1,'$.now_ms')
        WHERE id=json_extract($1,'$.token.job_id') AND {owns} AND EXISTS (
          SELECT 1 FROM files f WHERE f.id=json_extract(job.payload_json,'$.file_id')
          AND json_extract(f.probe_json,'$.plurx_audio_equivalence_v1')=json_extract($1,'$.record'))");
    // Test the running fence before completing the job. A replay that observes
    // an earlier success cannot graft onto a later fresh probe of the same file.
    let graft = format!("UPDATE files SET probe_json=json_set(probe_json,'$.plurx_audio_equivalence_v1',json_extract($1,'$.record'))
        WHERE id=(SELECT json_extract(job.payload_json,'$.file_id') FROM background_jobs job
            WHERE job.id=json_extract($1,'$.token.job_id') AND {owns})
          AND probe_json IS NOT NULL AND {needs}",
        needs = crate::scan::audio_equivalence::needs_measure_sql!("probe_json", "audio_streams"));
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
