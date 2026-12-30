-- One job's required resources, keyed on the job row. Every background-job
-- write checks this view correlated on an outer `job.id` (lease renewal,
-- finish, publish, domain renewal, the claim-effect triggers). SQLite pushes
-- such a correlation into a compound view only when it is constant for the
-- subquery, so the earlier UNION view rebuilt every job's resources on each
-- of those writes (70-1400 ms per apply on a loaded node). This view is a
-- single SELECT over `background_jobs`, so a correlated lookup flattens into
-- a primary-key search; the UNION runs inside the per-job aggregate only.
-- The rows are the earlier view's exactly: UNION keeps them distinct, and a
-- subtitle model job with no target keeps its NULL key (never satisfiable).
DROP VIEW background_job_required_resources;
-- next statement
CREATE VIEW background_job_required_resources AS
SELECT job.id AS job_id,resource.value AS resource_key FROM background_jobs job,
json_each((SELECT json_group_array(resource_key) FROM (
 SELECT file.resource_key FROM source_lease_job_scopes scope
 JOIN source_lease_file_resources file ON file.file_id=scope.file_id WHERE scope.job_id=job.id
 UNION
 SELECT root.resource_key FROM source_lease_job_scopes scope
 JOIN source_lease_root_resources root ON root.library_id=scope.library_id
 WHERE scope.job_id=job.id AND scope.file_id IS NULL
 UNION
 SELECT 'source_io' FROM source_lease_job_scopes scope WHERE scope.job_id=job.id AND scope.file_id IS NULL
  AND NOT EXISTS(SELECT 1 FROM source_lease_roots root WHERE root.library_id=scope.library_id)
 UNION
 SELECT 'provider:tmdb' WHERE job.kind IN ('library_scan','metadata_refresh')
 UNION
 SELECT 'provider:anilist' WHERE job.kind IN ('library_scan','metadata_refresh')
 UNION
 SELECT 'subtitle_model:'||job.target_node_id WHERE job.kind='subtitle_model_operation'))) resource;
