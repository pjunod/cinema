-- Version 4: a viewer's Prepare request lives on the title's own demand row
-- (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md). It is a dispatch hint with
-- an expiry, never execution authority: the common job token still owns the
-- scan, and the request ends when the title publishes or settles.
ALTER TABLE dv_title_jobs_demand ADD COLUMN prepare_until_ms INTEGER CHECK(prepare_until_ms IS NULL OR prepare_until_ms>0);
-- next statement
CREATE INDEX dv_title_jobs_prepare ON dv_title_jobs_demand(prepare_until_ms,revision)
 WHERE prepare_until_ms IS NOT NULL;
-- next statement
CREATE TRIGGER dv_title_jobs_prepare_settled
AFTER UPDATE OF terminal ON dv_title_jobs_demand
WHEN NEW.terminal=1 AND NEW.prepare_until_ms IS NOT NULL
BEGIN
 UPDATE dv_title_jobs_demand SET prepare_until_ms=NULL WHERE revision=NEW.revision;
END;
-- next statement
DROP TRIGGER dv_title_jobs_bind;
-- next statement
CREATE TRIGGER dv_title_jobs_bind
AFTER INSERT ON background_job_commands WHEN NEW.operation='bind_dv_title'
BEGIN
 -- Rotation replaces the row; the request the viewer made rides along in
 -- the command's result. A draining binary's command carries none.
 DELETE FROM dv_title_jobs_demand
 WHERE revision=json_extract(NEW.result_json,'$.previous_revision')
  AND json_extract(NEW.result_json,'$.rotate')=1;
 INSERT INTO dv_title_jobs_demand(revision,file_id,scanner_digest,scanner_generation,prepare_until_ms)
 SELECT json_extract(NEW.result_json,'$.revision'),json_extract(NEW.result_json,'$.file_id'),
  json_extract(NEW.request_json,'$.scanner'),json_extract(NEW.request_json,'$.generation'),
  json_extract(NEW.result_json,'$.prepare_until_ms')
 WHERE json_extract(NEW.result_json,'$.rotate')=1;
 UPDATE dv_title_jobs_demand SET scanner_digest=json_extract(NEW.request_json,'$.scanner'),
  scanner_generation=COALESCE(json_extract(NEW.request_json,'$.generation'),scanner_generation),
  terminal=CASE WHEN scanner_digest IS NOT json_extract(NEW.request_json,'$.scanner') THEN 0 ELSE terminal END
 WHERE revision=json_extract(NEW.result_json,'$.revision')
  AND (scanner_digest IS NOT json_extract(NEW.request_json,'$.scanner')
   OR scanner_generation<json_extract(NEW.request_json,'$.generation'));
 DELETE FROM background_job_commands WHERE id=NEW.id;
END;
-- next statement
DROP TRIGGER dv_title_jobs_publish;
-- next statement
CREATE TRIGGER dv_title_jobs_publish
AFTER INSERT ON background_job_commands WHEN NEW.operation='publish_dv_title'
BEGIN
 UPDATE files SET probe_json=json_set(probe_json,'$.plurx_dv_title_v1',
  json(json_extract(NEW.request_json,'$.output.stats')))
 WHERE id=json_extract(NEW.request_json,'$.output.file_id')
  AND json_extract(NEW.result_json,'$.outcome')='published';
 -- A published aggregate answers the Prepare request.
 UPDATE dv_title_jobs_demand SET aggregate_revision=revision,prepare_until_ms=NULL
 WHERE file_id=json_extract(NEW.request_json,'$.output.file_id')
  AND json_extract(NEW.result_json,'$.outcome')='published';
 UPDATE background_jobs SET state='succeeded',result_ref=json_extract(NEW.result_json,'$.result_ref'),
  owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL,
  revision=revision+1,updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
 WHERE id=json_extract(NEW.result_json,'$.job_id')
  AND json_extract(NEW.result_json,'$.outcome')='published';
 UPDATE background_job_waiters SET state='succeeded',result_ref='dv-title:'||job_id,
  updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
 WHERE job_id=json_extract(NEW.result_json,'$.job_id') AND state='pending'
  AND json_extract(NEW.result_json,'$.outcome')='published'
  AND NOT (consumer_kind='playback_qualification' AND EXISTS(SELECT 1 FROM files f
   WHERE f.id=json_extract(NEW.request_json,'$.output.file_id')
    AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||background_job_waiters.consumer_ref||'.identity')=background_job_waiters.consumer_ref
    AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||background_job_waiters.consumer_ref||'.source_size')=f.size
    AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||background_job_waiters.consumer_ref||'.source_mtime')=f.mtime));
 DELETE FROM background_job_commands WHERE id=NEW.id;
END;
-- next statement
DROP TABLE dv_title_jobs_schema;
-- next statement
CREATE TABLE dv_title_jobs_schema(singleton INTEGER PRIMARY KEY CHECK(singleton=1),version INTEGER NOT NULL CHECK(version IN (1,2,3,4)));
-- next statement
INSERT INTO dv_title_jobs_schema VALUES(1,4);
