CREATE TRIGGER analysis_ready_settles_build_interest
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.component = 'fragment_index' AND NEW.state = 'ready' AND OLD.state = 'submitted'
BEGIN
    UPDATE background_job_waiters SET state = 'succeeded', updated_at_ms = NEW.updated_at_ms,
        result_ref = (SELECT json_object('artifact_kind', 'fragment_index', 'artifact_key', artifact.cache_key,
            'node_id', NEW.target_node_id, 'blob_sha256', artifact.blob_sha256, 'bytes', artifact.bytes)
            FROM cluster_fragment_index_artifacts artifact WHERE artifact.cache_key = NEW.result_cache_key)
    WHERE request_scope = 'analysis' AND request_id = NEW.request_id AND state = 'pending'
        AND EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = background_job_waiters.job_id
            AND job.kind = 'fragment_index_build' AND job.state IN ('queued','running'))
        AND EXISTS (SELECT 1 FROM cluster_fragment_index_artifacts WHERE cache_key = NEW.result_cache_key);
    -- This target is finished. Unmap it before the build changes again: the
    -- projection of an unfinished or shared build would reopen its row.
    UPDATE cluster_fragment_index_jobs SET state = 'ready', owner_node_id = NULL, lease_expires_ms = NULL,
        last_error_code = NULL, updated_at_ms = NEW.updated_at_ms
    WHERE cache_key = NEW.result_cache_key AND target_node_id = NEW.target_node_id AND state IN ('queued','running')
        AND EXISTS (SELECT 1 FROM background_fragment_targets target
            JOIN background_job_waiters settled ON settled.job_id = target.job_id
            JOIN background_jobs job ON job.id = target.job_id
            WHERE target.cache_key = NEW.result_cache_key AND target.target_node_id = NEW.target_node_id
                AND settled.request_scope = 'analysis' AND settled.request_id = NEW.request_id
                AND settled.state = 'succeeded' AND job.state IN ('queued','running'));
    DELETE FROM background_fragment_targets
    WHERE cache_key = NEW.result_cache_key AND target_node_id = NEW.target_node_id
        AND EXISTS (SELECT 1 FROM background_job_waiters settled
            JOIN background_jobs job ON job.id = settled.job_id
            WHERE settled.job_id = background_fragment_targets.job_id
                AND settled.request_scope = 'analysis' AND settled.request_id = NEW.request_id
                AND settled.state = 'succeeded' AND job.state IN ('queued','running'));
    -- Nobody waits for a queued build any more, so it ends here. Targets still
    -- mapped to it have given up; their rows keep saying so.
    DELETE FROM background_fragment_targets
    WHERE job_id = (SELECT settled.job_id FROM background_job_waiters settled
            JOIN background_jobs job ON job.id = settled.job_id
            WHERE settled.request_scope = 'analysis' AND settled.request_id = NEW.request_id
                AND settled.state = 'succeeded' AND job.kind = 'fragment_index_build' AND job.state = 'queued')
        AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_fragment_targets.job_id
            AND open.state IN ('pending','awaiting_hydration'));
    UPDATE background_jobs SET state = 'succeeded', revision = revision + 1, updated_at_ms = NEW.updated_at_ms,
        result_ref = (SELECT result_ref FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = NEW.request_id)
    WHERE id = (SELECT job_id FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = NEW.request_id AND state = 'succeeded')
        AND kind = 'fragment_index_build' AND state = 'queued' AND revision < 9223372036854775807
        AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_jobs.id
            AND open.state IN ('pending','awaiting_hydration'));
    -- A running build that nobody waits for is asked to stop, exactly as when
    -- its last waiter is cancelled. The index it is making already exists.
    UPDATE background_jobs SET state = 'cancelling', revision = revision + 1, updated_at_ms = NEW.updated_at_ms
    WHERE id = (SELECT job_id FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = NEW.request_id AND state = 'succeeded')
        AND kind = 'fragment_index_build' AND state = 'running' AND revision < 9223372036854775807
        AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_jobs.id
            AND open.state IN ('pending','awaiting_hydration'));
END;
-- next statement
UPDATE background_job_waiters SET state = 'succeeded',
    result_ref = (SELECT json_object('artifact_kind', 'fragment_index', 'artifact_key', artifact.cache_key,
        'node_id', request.target_node_id, 'blob_sha256', artifact.blob_sha256, 'bytes', artifact.bytes)
        FROM analysis_requests request
        JOIN cluster_fragment_index_artifacts artifact ON artifact.cache_key = request.result_cache_key
        WHERE request.request_id = background_job_waiters.request_id)
WHERE request_scope = 'analysis' AND state = 'pending'
    AND EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = background_job_waiters.job_id
        AND job.kind = 'fragment_index_build' AND job.state IN ('queued','running'))
    AND EXISTS (SELECT 1 FROM analysis_requests request
        JOIN cluster_fragment_index_artifacts artifact ON artifact.cache_key = request.result_cache_key
        WHERE request.request_id = background_job_waiters.request_id
            AND request.component = 'fragment_index' AND request.state = 'ready');
-- next statement
UPDATE cluster_fragment_index_jobs SET state = 'ready', owner_node_id = NULL, lease_expires_ms = NULL,
    last_error_code = NULL
WHERE state IN ('queued','running','cancelled') AND EXISTS (SELECT 1 FROM background_fragment_targets target
    JOIN background_jobs job ON job.id = target.job_id
    JOIN background_job_waiters settled ON settled.job_id = target.job_id
    JOIN analysis_requests request ON request.request_id = settled.request_id
    WHERE target.cache_key = cluster_fragment_index_jobs.cache_key
        AND target.target_node_id = cluster_fragment_index_jobs.target_node_id
        AND job.kind = 'fragment_index_build' AND job.state IN ('queued','running')
        AND settled.request_scope = 'analysis' AND settled.state = 'succeeded'
        AND request.state = 'ready' AND request.result_cache_key = target.cache_key
        AND request.target_node_id = target.target_node_id);
-- next statement
DELETE FROM background_fragment_targets WHERE EXISTS (SELECT 1 FROM background_jobs job
    JOIN background_job_waiters settled ON settled.job_id = job.id
    JOIN analysis_requests request ON request.request_id = settled.request_id
    WHERE job.id = background_fragment_targets.job_id
        AND job.kind = 'fragment_index_build' AND job.state IN ('queued','running')
        AND settled.request_scope = 'analysis' AND settled.state = 'succeeded'
        AND request.state = 'ready' AND request.result_cache_key = background_fragment_targets.cache_key
        AND request.target_node_id = background_fragment_targets.target_node_id);
-- next statement
DELETE FROM background_fragment_targets WHERE EXISTS (SELECT 1 FROM background_jobs job
    JOIN background_job_waiters settled ON settled.job_id = job.id
    WHERE job.id = background_fragment_targets.job_id
        AND job.kind = 'fragment_index_build' AND job.state = 'queued'
        AND settled.request_scope = 'analysis' AND settled.state = 'succeeded')
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_fragment_targets.job_id
        AND open.state IN ('pending','awaiting_hydration'));
-- next statement
UPDATE background_jobs SET state = 'succeeded', revision = revision + 1,
    result_ref = (SELECT settled.result_ref FROM background_job_waiters settled
        WHERE settled.job_id = background_jobs.id AND settled.request_scope = 'analysis' AND settled.state = 'succeeded'
        ORDER BY settled.request_id LIMIT 1)
WHERE kind = 'fragment_index_build' AND state = 'queued' AND revision < 9223372036854775807
    AND EXISTS (SELECT 1 FROM background_job_waiters settled WHERE settled.job_id = background_jobs.id
        AND settled.request_scope = 'analysis' AND settled.state = 'succeeded' AND settled.result_ref IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_jobs.id
        AND open.state IN ('pending','awaiting_hydration'));
-- next statement
UPDATE background_jobs SET state = 'cancelling', revision = revision + 1
WHERE kind = 'fragment_index_build' AND state = 'running' AND revision < 9223372036854775807
    AND EXISTS (SELECT 1 FROM background_job_waiters settled WHERE settled.job_id = background_jobs.id
        AND settled.request_scope = 'analysis' AND settled.state = 'succeeded')
    AND NOT EXISTS (SELECT 1 FROM background_job_waiters open WHERE open.job_id = background_jobs.id
        AND open.state IN ('pending','awaiting_hydration'));
