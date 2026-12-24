CREATE TABLE queue_upkeep_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TRIGGER queue_upkeep_background_artwork_retention
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    DELETE FROM background_artwork_locations WHERE (artifact_key,node_id) IN (
        SELECT artifact_key,node_id FROM background_artwork_locations location
        WHERE verified_at_ms <= json_extract(NEW.request_json,'$.now_ms') - 604800000
          AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.state IN ('queued','running','cancelling')
            AND ((job.kind = 'artwork_derivative' AND json_extract(job.payload_json,'$.artifact_key') = location.artifact_key)
              OR (job.kind = 'artifact_hydrate' AND json_extract(job.payload_json,'$.artifact_key') = 'artwork:' || location.artifact_key)))
        ORDER BY verified_at_ms,artifact_key,node_id LIMIT 128
    );
END;
-- next statement
CREATE TRIGGER queue_upkeep_background_transcode_artifacts_retention
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    DELETE FROM background_transcode_artifacts WHERE (recipe_hash,manifest_digest) IN (
        SELECT recipe_hash,manifest_digest FROM background_transcode_artifacts artifact
        WHERE built_at_ms < json_extract(NEW.request_json,'$.now_ms') - 604800000
          AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations location
            WHERE location.recipe_hash = artifact.recipe_hash AND location.manifest_digest = artifact.manifest_digest)
          AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.state IN ('queued','running','cancelling')
            AND ((job.kind = 'transcode_prepare' AND json_extract(job.payload_json,'$.file_id') = artifact.file_id)
              OR (job.kind = 'artifact_hydrate' AND json_extract(job.payload_json,'$.artifact_key') = 'transcode:' || artifact.recipe_hash || ':' || artifact.manifest_digest)))
        ORDER BY built_at_ms,recipe_hash,manifest_digest LIMIT 128
    );
END;
-- next statement
CREATE TRIGGER queue_upkeep_background_transcode_artifacts_legacy_proof
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    INSERT INTO background_transcode_artifacts(recipe_hash,manifest_digest,file_id,source_size,source_mtime,recipe_version,built_by_node_id,built_at_ms)
    SELECT location.recipe_hash, location.manifest_digest, file.id, file.size, file.mtime,
        recipe.recipe_version, location.node_id, job.updated_at_ms
FROM background_jobs job JOIN files file ON file.id = json_extract(job.payload_json,'$.file_id')
JOIN transcode_cache_locations location
  ON location.recipe_hash = json_extract(CASE WHEN json_valid(job.result_ref) THEN job.result_ref ELSE '{}' END,'$.recipe_hash')
  AND location.manifest_digest = json_extract(CASE WHEN json_valid(job.result_ref) THEN job.result_ref ELSE '{}' END,'$.manifest_digest')
  AND location.node_id = json_extract(CASE WHEN json_valid(job.result_ref) THEN job.result_ref ELSE '{}' END,'$.node_id')
JOIN transcode_cache_recipes recipe ON recipe.recipe_hash = location.recipe_hash AND recipe.file_id = file.id
WHERE job.kind = 'transcode_prepare' AND job.state = 'succeeded' AND location.complete = 1
  AND location.storage_class = 'local' AND length(location.recipe_hash) = 64 AND length(location.manifest_digest) = 64
  AND recipe.recipe_version = json_extract(CASE WHEN json_valid(job.result_ref) THEN job.result_ref ELSE '{}' END,'$.recipe_version')
  AND file.size = json_extract(job.payload_json,'$.source_size') AND file.mtime = json_extract(job.payload_json,'$.source_mtime')
  AND NOT EXISTS (SELECT 1 FROM background_transcode_artifacts existing
    WHERE existing.recipe_hash = location.recipe_hash AND existing.manifest_digest = location.manifest_digest)
    ORDER BY job.updated_at_ms,job.id LIMIT MIN(128, MAX(0,32768 - (SELECT COUNT(*) FROM background_transcode_artifacts)))
    ON CONFLICT(recipe_hash,manifest_digest) DO NOTHING;
END;
-- next statement
CREATE TRIGGER queue_upkeep_background_prediction_upkeep
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    UPDATE background_predictions SET state = 'retired', updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE state = 'pending' AND expires_ms <= json_extract(NEW.request_json,'$.now_ms');
    DELETE FROM background_predictions WHERE request_id IN (
        SELECT request_id FROM background_predictions
        WHERE state <> 'pending' AND updated_at_ms <= json_extract(NEW.request_json,'$.now_ms') - 604800000
        ORDER BY updated_at_ms, request_id LIMIT 128);
END;
-- next statement
CREATE TRIGGER queue_upkeep_background_transcode_producer_backfill
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    UPDATE background_transcode_artifacts SET producer_payload = (
        SELECT job.payload_json FROM background_jobs job WHERE job.kind = 'transcode_prepare' AND job.payload_version = 1
          AND job.state = 'succeeded' AND json_valid(job.result_ref)
          AND json_extract(job.result_ref,'$.recipe_hash') = background_transcode_artifacts.recipe_hash
          AND json_extract(job.result_ref,'$.manifest_digest') = background_transcode_artifacts.manifest_digest
          AND json_extract(job.payload_json,'$.file_id') = background_transcode_artifacts.file_id
          AND json_extract(job.payload_json,'$.source_size') = background_transcode_artifacts.source_size
          AND json_extract(job.payload_json,'$.source_mtime') = background_transcode_artifacts.source_mtime
        ORDER BY job.updated_at_ms DESC,job.id DESC LIMIT 1)
    WHERE (recipe_hash,manifest_digest) IN (
        SELECT artifact.recipe_hash,artifact.manifest_digest FROM background_transcode_artifacts artifact
        WHERE artifact.producer_payload IS NULL AND EXISTS (SELECT 1 FROM background_jobs job
          WHERE job.kind = 'transcode_prepare' AND job.state = 'succeeded' AND job.payload_version = 1
            AND json_valid(job.result_ref) AND json_extract(job.result_ref,'$.recipe_hash') = artifact.recipe_hash
            AND json_extract(job.result_ref,'$.manifest_digest') = artifact.manifest_digest)
        ORDER BY artifact.built_at_ms,artifact.recipe_hash,artifact.manifest_digest LIMIT 128);
END;
-- next statement
CREATE TRIGGER queue_upkeep_background_artifact_repair_advance
BEFORE INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    UPDATE background_artifact_repairs SET
        artifact_key = CASE WHEN phase = 'building' AND (
            SELECT state FROM background_job_waiters waiter WHERE waiter.request_scope = 'artifact-repair'
              AND waiter.request_id = background_artifact_repairs.id || ':build') = 'succeeded'
          THEN (SELECT COALESCE(CASE json_extract(waiter.result_ref,'$.artifact_kind') WHEN 'artwork' THEN 'artwork:' END || json_extract(waiter.result_ref,'$.artifact_key'),
              'transcode:' || json_extract(waiter.result_ref,'$.recipe_hash') || ':' || json_extract(waiter.result_ref,'$.manifest_digest'))
            FROM background_job_waiters waiter WHERE waiter.request_scope = 'artifact-repair' AND waiter.request_id = background_artifact_repairs.id || ':build')
          ELSE artifact_key END,
        phase = CASE
          WHEN expires_ms <= json_extract(NEW.request_json,'$.now_ms') OR EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || target_node_id) OR (phase NOT IN ('ready','failed') AND json_extract(producer_payload,'$.kind') = 'transcode_prepare' AND NOT EXISTS (SELECT 1 FROM files WHERE id = json_extract(producer_payload,'$.file_id') AND size = json_extract(producer_payload,'$.source_size') AND mtime = json_extract(producer_payload,'$.source_mtime'))) THEN 'failed'
          WHEN phase = 'copying' AND EXISTS (SELECT 1 FROM background_job_waiters waiter JOIN background_jobs job ON job.id = waiter.job_id
        WHERE waiter.request_scope = 'artifact-repair' AND waiter.request_id = background_artifact_repairs.id || ':copy'
          AND waiter.state = 'pending' AND job.state = 'queued')
      AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations location WHERE location.complete = 1
        AND 'transcode:' || location.recipe_hash || ':' || location.manifest_digest = background_artifact_repairs.artifact_key
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || location.node_id))
      AND NOT EXISTS (SELECT 1 FROM background_artwork_locations location WHERE 'artwork:' || location.artifact_key = background_artifact_repairs.artifact_key
        AND location.verified_at_ms > json_extract(NEW.request_json,'$.now_ms') - 604800000
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || location.node_id)) THEN CASE WHEN producer_payload IS NULL THEN 'failed' ELSE 'build' END
          WHEN (SELECT state FROM background_job_waiters waiter WHERE waiter.request_scope = 'artifact-repair'
            AND waiter.request_id = background_artifact_repairs.id || ':' || CASE background_artifact_repairs.phase WHEN 'copying' THEN 'copy' WHEN 'building' THEN 'build' ELSE 'deliver' END) = 'succeeded'
            THEN CASE phase WHEN 'building' THEN 'deliver' ELSE 'ready' END
          ELSE CASE WHEN phase = 'copying' AND producer_payload IS NOT NULL AND (SELECT state FROM background_job_waiters WHERE request_scope = 'artifact-repair' AND request_id = background_artifact_repairs.id || ':copy') = 'failed' THEN 'build' ELSE 'failed' END END,
        updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id IN (SELECT id FROM background_artifact_repairs WHERE phase NOT IN ('ready','failed') AND (expires_ms <= json_extract(NEW.request_json,'$.now_ms')
      OR EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || target_node_id)
      OR (phase NOT IN ('ready','failed') AND json_extract(producer_payload,'$.kind') = 'transcode_prepare' AND NOT EXISTS (SELECT 1 FROM files WHERE id = json_extract(producer_payload,'$.file_id') AND size = json_extract(producer_payload,'$.source_size') AND mtime = json_extract(producer_payload,'$.source_mtime')))
      OR (phase = 'copying' AND EXISTS (SELECT 1 FROM background_job_waiters waiter JOIN background_jobs job ON job.id = waiter.job_id
        WHERE waiter.request_scope = 'artifact-repair' AND waiter.request_id = background_artifact_repairs.id || ':copy'
          AND waiter.state = 'pending' AND job.state = 'queued')
      AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations location WHERE location.complete = 1
        AND 'transcode:' || location.recipe_hash || ':' || location.manifest_digest = background_artifact_repairs.artifact_key
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || location.node_id))
      AND NOT EXISTS (SELECT 1 FROM background_artwork_locations location WHERE 'artwork:' || location.artifact_key = background_artifact_repairs.artifact_key
        AND location.verified_at_ms > json_extract(NEW.request_json,'$.now_ms') - 604800000
        AND NOT EXISTS (SELECT 1 FROM settings WHERE key = 'internal.cluster_job_owner_removed.' || location.node_id)))
      OR (phase IN ('copying','building','delivering') AND EXISTS (SELECT 1 FROM background_job_waiters waiter
        WHERE waiter.request_scope = 'artifact-repair' AND waiter.request_id = background_artifact_repairs.id || ':' ||
            CASE background_artifact_repairs.phase WHEN 'copying' THEN 'copy' WHEN 'building' THEN 'build' ELSE 'deliver' END
          AND waiter.state IN ('succeeded','failed','cancelled')))) ORDER BY updated_at_ms,id LIMIT 128);
    DELETE FROM background_artifact_repairs WHERE id IN (SELECT id FROM background_artifact_repairs
      WHERE phase IN ('ready','failed') AND updated_at_ms < json_extract(NEW.request_json,'$.now_ms') - 604800000
      ORDER BY updated_at_ms,id LIMIT 128);
END;
-- next statement
CREATE TRIGGER queue_upkeep_command
AFTER INSERT ON queue_upkeep_commands WHEN NEW.operation = 'maintain'
BEGIN
    UPDATE background_job_waiters SET state = 'failed', last_error_code = 'index_retry_window_expired',
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE (request_scope, request_id) IN (SELECT request_scope, request_id FROM background_job_waiters
        WHERE state = 'pending' AND retry_deadline_ms > 0 AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms')
        ORDER BY retry_deadline_ms, request_scope, request_id LIMIT 128);
    UPDATE background_job_waiters SET state = 'cancelled', updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE (request_scope, request_id) IN (SELECT delivery.request_scope, delivery.request_id FROM background_job_waiters delivery
        WHERE delivery.consumer_kind = 'background_delivery' AND delivery.state = 'pending'
            AND NOT EXISTS (SELECT 1 FROM background_job_waiters interest
                WHERE interest.job_id = delivery.consumer_ref AND interest.target_node_id = delivery.target_node_id
                    AND interest.state = 'awaiting_hydration'
                    AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract(NEW.request_json, '$.now_ms')))
        ORDER BY delivery.request_scope, delivery.request_id LIMIT 128);

    UPDATE background_job_waiters SET state = 'cancelled',
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE (request_scope, request_id) IN (
        SELECT waiter.request_scope, waiter.request_id
        FROM json_each(NEW.request_json, '$.expired_waiters') due
        CROSS JOIN background_job_waiters waiter
          ON waiter.request_scope = json_extract(due.value, '$[0]') AND waiter.request_id = json_extract(due.value, '$[1]')
        WHERE waiter.state IN ('pending','awaiting_hydration')
          AND waiter.deadline_ms <= json_extract(NEW.request_json, '$.now_ms')
        ORDER BY waiter.deadline_ms, waiter.request_scope, waiter.request_id LIMIT 128);
    UPDATE background_jobs SET priority = COALESCE((SELECT MAX(priority)
        FROM background_job_waiters WHERE job_id = background_jobs.id
          AND state IN ('pending','awaiting_hydration')
          AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json, '$.now_ms'))), 0)
    WHERE id IN (SELECT job_id FROM background_job_waiters
        WHERE state IN ('cancelled','failed') AND updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
        ORDER BY job_id LIMIT 128)
      -- `+`: by state this would read every open job to find the listed ones.
      AND +state IN ('queued','running');
    UPDATE background_jobs SET state = 'failed',
        failed_attempts = failed_attempts + CASE WHEN state = 'running' THEN 1 ELSE 0 END,
        last_error_code = 'index_retry_window_expired', owner_node_id = NULL,
        owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id IN (SELECT id FROM background_jobs WHERE retry_deadline_ms > 0
        AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms')
        AND (state = 'queued' OR (state = 'running' AND lease_expires_ms <= json_extract(NEW.request_json, '$.now_ms')))
        AND revision < 9223372036854775807 ORDER BY retry_deadline_ms, id LIMIT 128);
    UPDATE background_jobs SET
        state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE 'cancelling' END,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id IN (SELECT job.id FROM (
            SELECT value AS id FROM json_each(NEW.request_json, '$.orphan_jobs')
            -- Jobs whose last waiter this pass has just settled.
            UNION SELECT job_id FROM background_job_waiters INDEXED BY background_job_waiters_settled_at
              WHERE state IN ('cancelled','failed') AND updated_at_ms = json_extract(NEW.request_json, '$.now_ms')) due
        CROSS JOIN background_jobs job ON job.id = due.id
        WHERE job.state IN ('queued','running') AND job.revision < 9223372036854775807
          AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
          AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
            AND remaining.kind = 'fragment_index_build'
            AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
        ORDER BY job.id LIMIT 128);
    UPDATE background_jobs SET state = 'cancelled', owner_node_id = NULL,
        owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id IN (SELECT id FROM background_jobs WHERE state = 'cancelling'
        AND lease_expires_ms <= json_extract(NEW.request_json, '$.now_ms')
        AND revision < 9223372036854775807 ORDER BY lease_expires_ms, id LIMIT 128);
    UPDATE background_jobs SET state = 'failed', failed_attempts = failed_attempts + 1,
        last_error_code = 'execution_abandoned', owner_node_id = NULL,
        owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id IN (SELECT id FROM background_jobs WHERE state = 'running'
        AND ((kind != 'fragment_index_build' AND failed_attempts >= attempt_limit - 1)
          OR (kind = 'fragment_index_build' AND NOT EXISTS (SELECT 1 FROM background_job_waiters interest
            WHERE interest.job_id = background_jobs.id AND interest.state = 'pending'
              AND interest.failed_attempts + CASE WHEN interest.participation_fence = background_jobs.fence THEN 1 ELSE 0 END < interest.attempt_limit
              AND (interest.retry_deadline_ms = 0 OR interest.retry_deadline_ms > json_extract(NEW.request_json, '$.now_ms')))))
        AND lease_expires_ms <= json_extract(NEW.request_json, '$.now_ms')
        AND revision < 9223372036854775807 ORDER BY lease_expires_ms, id LIMIT 128);
    DELETE FROM background_job_attempts WHERE (job_id, fence) IN (
        SELECT old.job_id, old.fence
        FROM json_each(NEW.request_json, '$.old_attempts') due
        CROSS JOIN background_job_attempts old
          ON old.job_id = json_extract(due.value, '$[0]') AND old.fence = json_extract(due.value, '$[1]')
        WHERE old.finished_at_ms IS NOT NULL
          AND old.resolve_until_ms <= json_extract(NEW.request_json, '$.now_ms')
          AND ((SELECT COUNT(*) FROM background_job_attempts newer
            WHERE newer.job_id = old.job_id AND newer.finished_at_ms IS NOT NULL
              AND newer.fence > old.fence) >= 16
            OR ((SELECT COUNT(*) FROM background_job_attempts) >= 39872
              AND EXISTS (SELECT 1 FROM background_job_attempts newer
                WHERE newer.job_id = old.job_id AND newer.fence > old.fence)))
        ORDER BY old.finished_at_ms, old.job_id, old.fence LIMIT 128);
    DELETE FROM background_job_waiters WHERE (request_scope, request_id) IN (
        SELECT request_scope, request_id FROM background_job_waiters
        WHERE state IN ('succeeded','failed','cancelled') AND retain_identity = 0
          AND receipt_expires_ms <= json_extract(NEW.request_json, '$.now_ms')
        ORDER BY receipt_expires_ms, request_scope, request_id LIMIT 128);
    -- Receipt pressure (MAX_WAITERS - 8 pages = 15360): the oldest terminal
    -- INTERNAL receipts compact a page per pass. User-scoped and
    -- identity-retaining receipts keep their full seven-day window, and a
    -- receipt whose job is still active is never touched; internal producers
    -- re-derive demand from their domain tables, so nothing finished re-runs.
    -- A zero LIMIT prevents SQLite from opening the candidate scan below
    -- pressure. A WHERE guard can be evaluated after building the IN list.
    DELETE FROM background_job_waiters WHERE (request_scope, request_id) IN (
        SELECT waiter.request_scope, waiter.request_id
        FROM json_each(NEW.request_json, '$.pressure_receipts') due
        CROSS JOIN background_job_waiters waiter
          ON waiter.request_scope = json_extract(due.value, '$[0]') AND waiter.request_id = json_extract(due.value, '$[1]')
        WHERE waiter.state IN ('succeeded','failed','cancelled') AND waiter.retain_identity = 0
          AND waiter.request_scope NOT LIKE 'user:%'
          AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = waiter.job_id
            AND job.state IN ('queued','running','cancelling'))
        ORDER BY waiter.updated_at_ms, waiter.request_scope, waiter.request_id
        LIMIT CASE WHEN (SELECT COUNT(*) FROM background_job_waiters) >= 15360
                   THEN 128 ELSE 0 END);
    DELETE FROM background_jobs WHERE id IN (
        SELECT job.id FROM background_jobs job INDEXED BY background_jobs_settled_at
        WHERE job.state IN ('succeeded','failed','cancelled')
          AND job.updated_at_ms <= CASE WHEN (SELECT COUNT(*) FROM background_jobs) >= 9000
            THEN 9223372036854775807 ELSE json_extract(NEW.request_json, '$.now_ms') - 604800000 END
          AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
            AND remaining.kind = 'fragment_index_build'
            AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
          AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
        ORDER BY job.updated_at_ms, job.id LIMIT 128);
    DELETE FROM queue_upkeep_commands WHERE id = NEW.id;
END;
