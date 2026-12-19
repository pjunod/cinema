//! Publish the metadata-only scan under its running job fence. Both stores
//! apply the catalogue graft, the active-area outcome row, job completion and
//! waiting consumers atomically.
use sha2::{Digest, Sha256};

use super::background_jobs::{encode, file_job_ownership_sql, JobToken, QueueSql};
use crate::{
    error::StoreError,
    scan::{
        dv_active_area::{StoredKind, StoredOutcome},
        dv_levels::{DvLevelsRecord, PARSER},
    },
};

pub(super) async fn publish<T: QueueSql>(
    store: &T,
    token: JobToken,
    record: &DvLevelsRecord,
    active_area: &StoredOutcome,
    now_ms: i64,
) -> Result<bool, StoreError> {
    token.validate()?;
    // An unreadable record has no active area to report, and only it. A
    // recorded one may still have a refused active area: the levels stand.
    let unreadable = matches!(record, DvLevelsRecord::Unreadable { .. });
    if !active_area.well_formed() || unreadable != (active_area.outcome == StoredKind::Unreadable) {
        return Err(StoreError::Task(
            "DV active-area outcome does not match its levels record".into(),
        ));
    }
    // The reference names both results, so a replay that changed either is
    // refused rather than acknowledged.
    let digest = hex::encode(Sha256::digest(
        encode(&serde_json::json!({"record": record, "active_area": active_area}))?.as_bytes(),
    ));
    let reference = format!("dv-levels:{}:{digest}", token.claim_id);
    let body = encode(&serde_json::json!({
        "token":token, "record":record, "active_area":active_area, "parser":PARSER,
        "reference":reference, "now_ms":now_ms,
    }))?;
    let owns = file_job_ownership_sql(
        "dv_levels_scan",
        "$1",
        "json_extract(job.payload_json,'$.file_id')",
    );
    let finish = format!("UPDATE background_jobs AS job SET state='succeeded',
        result_ref=json_extract($1,'$.reference'), owner_node_id=NULL, owner_boot_id=NULL,
        claim_id=NULL, lease_expires_ms=NULL, revision=revision+1, updated_at_ms=json_extract($1,'$.now_ms')
        WHERE id=json_extract($1,'$.token.job_id') AND {owns} AND EXISTS (
          SELECT 1 FROM files f WHERE f.id=json_extract(job.payload_json,'$.file_id')
          AND f.dv_rpu_present=1 AND f.dv_profile IN (5,7,8) AND f.video_codec='hevc'
          AND json_extract(f.probe_json,'$.plurx_dv_levels_v1')=json_extract($1,'$.record')
          AND EXISTS (SELECT 1 FROM dv_active_area a WHERE a.file_id=f.id
            AND a.source_size=f.size AND a.source_mtime=f.mtime
            AND a.outcome=json_extract($1,'$.active_area.outcome')
            AND a.body IS json_extract($1,'$.active_area.body')))");
    // Test the running fence before completing the job. A replay that observes
    // an earlier success cannot graft onto a later fresh probe of the same file.
    // `fenced` is the file the running job owns, still a Dolby Vision HEVC
    // source whose record this read may replace.
    let fenced = format!(
        "id=(SELECT json_extract(job.payload_json,'$.file_id') FROM background_jobs job
            WHERE job.id=json_extract($1,'$.token.job_id') AND {owns})
          AND video_codec='hevc' AND dv_rpu_present=1 AND dv_profile IN (5,7,8)
          AND probe_json IS NOT NULL AND {needs_read}",
        needs_read = crate::scan::dv_levels::needs_read_sql!("probe_json")
    );
    // The outcome row first: the graft makes `fenced` false, so the row is
    // written exactly when the graft that follows it is.
    let active_area_row = super::dv_active_area::upsert_sql(&fenced);
    let graft = format!("UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_levels_v1',json_extract($1,'$.record'))
        WHERE {fenced}");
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
            (active_area_row, body.clone()),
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
