-- New Store writers dispatch directly to command family tables. Legacy
-- handlers stay installed for one release because older voters validate
-- their exact definitions on restart. Both paths use the same atomic
-- command envelope and the same domain writes. New nested writes also
-- target their family directly, so they never prepare the legacy forest.
--
-- Keep same-operation trigger creation order aligned with the original
-- handlers. The family-specific context readers only act while their
-- command envelope is present.
CREATE TABLE background_job_lifecycle_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_waiter_cancel_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_maintenance_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_predictions_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_resources_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_artwork_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_transcode_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_copy_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_fragment_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_analysis_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_subtitle_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_viewers_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_source_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_dv_refit_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TABLE background_job_dv_title_commands (
    id TEXT PRIMARY KEY,
    operation TEXT NOT NULL,
    request_json TEXT NOT NULL CHECK (json_valid(request_json)),
    result_json TEXT NOT NULL CHECK (json_valid(result_json))
) STRICT;
-- next statement
CREATE TRIGGER job_dispatch_background_job_renew_command
AFTER INSERT ON background_job_lifecycle_commands WHEN NEW.operation = 'renew'
BEGIN
    UPDATE background_jobs SET
        revision = revision + 1,
        lease_expires_ms = json_extract(NEW.request_json, '$.now_ms') + 30000,
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id IN (SELECT json_extract(value, '$.token.job_id')
        FROM json_each(NEW.result_json)
        WHERE json_extract(value, '$.outcome') = 'renewed');
    UPDATE background_job_reservations SET
        expires_at_ms = json_extract(NEW.request_json, '$.now_ms') + 30000
    WHERE job_id IN (SELECT json_extract(value, '$.token.job_id')
        FROM json_each(NEW.result_json)
        WHERE json_extract(value, '$.outcome') = 'renewed');
    DELETE FROM background_job_lifecycle_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_cancel_waiter_command
AFTER INSERT ON background_job_waiter_cancel_commands WHEN NEW.operation = 'cancel_waiter'
BEGIN
    UPDATE background_job_waiters SET state = 'cancelled',
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE request_scope = json_extract(NEW.request_json, '$.scope')
        AND request_id = json_extract(NEW.request_json, '$.request_id')
        AND state IN ('pending','awaiting_hydration');
    UPDATE background_jobs SET priority = COALESCE((
        SELECT MAX(priority) FROM background_job_waiters
        WHERE job_id = background_jobs.id AND state IN ('pending','awaiting_hydration')
          AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json, '$.now_ms'))), 0)
    WHERE id = json_extract(NEW.result_json, '$.job_id')
        AND state IN ('queued','running');
    UPDATE background_jobs SET
        state = CASE WHEN state = 'queued' THEN 'cancelled' ELSE 'cancelling' END,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id = json_extract(NEW.result_json, '$.job_id')
        AND state IN ('queued','running') AND revision < 9223372036854775807
        AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = background_jobs.id AND state IN ('pending','awaiting_hydration')
              AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json, '$.now_ms')));
    DELETE FROM background_job_waiter_cancel_commands WHERE id = NEW.id;
END;
-- next statement
DROP TRIGGER background_analysis_cancelled;
-- next statement
CREATE TRIGGER background_analysis_cancelled
AFTER UPDATE OF state, cancel_requested ON analysis_requests
WHEN NEW.component = 'fragment_index' AND (NEW.state = 'cancelled' OR NEW.cancel_requested = 1)
    AND (OLD.state != 'cancelled' AND OLD.cancel_requested = 0)
BEGIN
    UPDATE background_job_legacy SET state = 'cancelled', outcome = 'request_cancelled', updated_at_ms = NEW.updated_at_ms
    WHERE legacy_key = 'analysis:' || NEW.request_id AND state = 'awaiting_import';
    INSERT INTO background_job_waiter_cancel_commands (id, operation, request_json, result_json)
    SELECT 'analysis-cancel:' || NEW.request_id, 'cancel_waiter',
        json_object('scope', 'analysis', 'request_id', NEW.request_id, 'now_ms', NEW.updated_at_ms),
        json_object('job_id', job_id, 'cancelled', json('true'))
    FROM background_job_waiters WHERE request_scope = 'analysis' AND request_id = NEW.request_id
        AND state IN ('pending','awaiting_hydration');
END;
-- next statement
-- Recreate the later UPDATE triggers in their inherited order.
DROP TRIGGER IF EXISTS background_subtitle_cancelled;
-- next statement
CREATE TRIGGER background_subtitle_cancelled
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.component = 'subtitle_source' AND NEW.state = 'cancelled' AND OLD.state IN ('queued','running','submitted')
BEGIN
    UPDATE background_jobs SET state = CASE state WHEN 'running' THEN 'cancelling' ELSE 'cancelled' END,
        revision = revision + 1, updated_at_ms = NEW.updated_at_ms, last_error_code = 'subtitle_request_cancelled'
    WHERE kind = 'subtitle_extract' AND json_extract(payload_json, '$.source_generation') = NEW.request_id AND state IN ('queued','running');
END;
-- next statement
DROP TRIGGER IF EXISTS background_subtitle_promoted;
-- next statement
CREATE TRIGGER background_subtitle_promoted
AFTER UPDATE OF priority ON analysis_requests
WHEN NEW.component = 'subtitle_source' AND NEW.priority = 'foreground'
BEGIN
    UPDATE background_jobs SET priority = 2, revision = revision + 1
    WHERE kind = 'subtitle_extract' AND json_extract(payload_json, '$.source_generation') = NEW.request_id AND state = 'queued' AND priority < 2;
END;
-- next statement
DROP TRIGGER IF EXISTS background_prediction_completed;
-- next statement
CREATE TRIGGER background_prediction_completed
AFTER UPDATE OF state ON analysis_requests WHEN NEW.state IN ('ready','failed','cancelled')
BEGIN
    UPDATE background_predictions SET state = 'settled', updated_at_ms = NEW.updated_at_ms
    WHERE request_id = NEW.request_id AND state = 'pending';
END;
-- next statement
DROP TRIGGER IF EXISTS background_analysis_viewers_submitted;
-- next statement
CREATE TRIGGER background_analysis_viewers_submitted
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.component = 'fragment_index' AND NEW.state = 'submitted' AND OLD.state != 'submitted'
BEGIN
    UPDATE background_job_waiters SET
        job_id = (SELECT job_id FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = NEW.request_id),
        consumer_kind = 'playback_fragment', updated_at_ms = NEW.updated_at_ms
    WHERE request_scope = 'playback-analysis' AND job_id = NEW.request_id
        AND state = 'pending' AND deadline_ms > NEW.updated_at_ms
        AND EXISTS (SELECT 1 FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = NEW.request_id);

    UPDATE background_jobs SET priority = 3
    WHERE id = (SELECT job_id FROM background_job_waiters
        WHERE request_scope = 'analysis' AND request_id = NEW.request_id)
      AND state IN ('queued','running')
      AND EXISTS (SELECT 1 FROM background_job_waiters waiter
          WHERE waiter.job_id = background_jobs.id
            AND waiter.consumer_kind = 'playback_fragment'
            AND waiter.state = 'pending' AND waiter.deadline_ms > NEW.updated_at_ms);
END;
-- next statement
DROP TRIGGER IF EXISTS background_analysis_viewer_request_retired;
-- next statement
CREATE TRIGGER background_analysis_viewer_request_retired
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.component = 'fragment_index' AND NEW.state IN ('failed','cancelled')
    AND OLD.state NOT IN ('failed','cancelled')
BEGIN
    UPDATE background_job_waiters SET state = 'cancelled', updated_at_ms = NEW.updated_at_ms
    WHERE request_scope = 'playback-analysis'
      AND json_extract(consumer_ref, '$.analysis_request_id') = NEW.request_id
      AND state IN ('pending','awaiting_hydration');
END;
-- next statement
DROP TRIGGER IF EXISTS analysis_source_renew;
-- next statement
CREATE TRIGGER analysis_source_renew
AFTER UPDATE OF lease_expires_ms ON analysis_requests
WHEN NEW.state = 'running' AND NEW.fence = OLD.fence
    AND NEW.lease_expires_ms > OLD.lease_expires_ms
BEGIN
    UPDATE analysis_source_reservations SET expires_at_ms = NEW.lease_expires_ms
    WHERE request_id = NEW.request_id AND fence = NEW.fence;
END;
-- next statement
DROP TRIGGER IF EXISTS analysis_source_release_on_success;
-- next statement
CREATE TRIGGER analysis_source_release_on_success
AFTER UPDATE OF state ON analysis_requests
WHEN OLD.state = 'running' AND NEW.state IN ('submitted','ready')
BEGIN
    DELETE FROM analysis_source_reservations
    WHERE request_id = NEW.request_id AND fence = NEW.fence;
END;
-- next statement
DROP TRIGGER IF EXISTS analysis_coordination_consume_claim_permit;
-- next statement
CREATE TRIGGER analysis_coordination_consume_claim_permit
AFTER UPDATE OF state,fence ON analysis_requests
WHEN NEW.pipeline_version LIKE 'coordination-contract:%'
 AND NEW.state='running' AND NEW.fence>OLD.fence
BEGIN
 UPDATE analysis_coordination_roles SET claim_permit_node=NULL,claim_permit_fence=NULL
 WHERE request_id=NEW.request_id;
END;
-- next statement
DROP TRIGGER IF EXISTS analysis_source_reserve_on_claim;
-- next statement
CREATE TRIGGER analysis_source_reserve_on_claim
AFTER UPDATE OF state,fence ON analysis_requests
WHEN NEW.state='running' AND NEW.fence>OLD.fence
 AND NEW.component IN ('fragment_index','skip_markers')
 AND NEW.pipeline_version NOT LIKE 'coordination-contract:%'
BEGIN
 DELETE FROM analysis_source_reservations WHERE request_id=NEW.request_id
   OR expires_at_ms<=NEW.updated_at_ms;
 INSERT INTO analysis_source_reservations(request_id,resource_key,fence,expires_at_ms)
 SELECT NEW.request_id,resource_key,NEW.fence,NEW.lease_expires_ms
 FROM analysis_required_resources WHERE request_id=NEW.request_id;
END;
-- next statement
DROP TRIGGER IF EXISTS source_lease_analysis_claim;
-- next statement
CREATE TRIGGER source_lease_analysis_claim AFTER UPDATE OF state,fence ON analysis_requests
WHEN NEW.state='running' AND NEW.fence>OLD.fence
 AND NEW.component IN ('fragment_index','skip_markers')
 AND NEW.pipeline_version NOT LIKE 'coordination-contract:%'
 AND NEW.owner_node_id IS NOT NULL AND NEW.lease_expires_ms IS NOT NULL
 AND EXISTS(SELECT 1 FROM analysis_required_resources r WHERE r.request_id=NEW.request_id)
BEGIN
  INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
  SELECT 'analysis:'||hex(NEW.request_id)||':'||NEW.fence,'analysis',NEW.request_id,NEW.fence,NEW.owner_node_id,
    json_object('kind','analysis','component',NEW.component,'trigger',NEW.trigger),
    (SELECT json_group_array(resource_key) FROM (SELECT DISTINCT resource_key FROM analysis_required_resources
       WHERE request_id=NEW.request_id ORDER BY resource_key)),
    'active',NEW.updated_at_ms,NEW.updated_at_ms,NEW.lease_expires_ms
  ON CONFLICT(lease_id) DO NOTHING;
END;
-- next statement
DROP TRIGGER IF EXISTS source_lease_analysis_renew;
-- next statement
CREATE TRIGGER source_lease_analysis_renew AFTER UPDATE OF lease_expires_ms ON analysis_requests
WHEN NEW.state='running' AND NEW.fence=OLD.fence AND NEW.lease_expires_ms>OLD.lease_expires_ms
BEGIN
  UPDATE source_leases SET expires_at_ms=NEW.lease_expires_ms,renewed_at_ms=NEW.updated_at_ms
  WHERE owner_kind='analysis' AND work_id=NEW.request_id AND fence=NEW.fence;
END;
-- next statement
DROP TRIGGER IF EXISTS source_lease_analysis_success;
-- next statement
CREATE TRIGGER source_lease_analysis_success AFTER UPDATE OF state ON analysis_requests
WHEN OLD.state='running' AND NEW.state IN ('submitted','ready')
BEGIN
  DELETE FROM source_leases WHERE owner_kind='analysis' AND work_id=NEW.request_id AND fence=NEW.fence;
END;
-- next statement
DROP TRIGGER IF EXISTS analysis_requests_bound_terminal_history;
-- next statement
CREATE TRIGGER analysis_requests_bound_terminal_history
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.state IN ('ready', 'failed', 'cancelled')
 AND OLD.state NOT IN ('ready', 'failed', 'cancelled')
BEGIN
    -- NEW's group beyond its 20 newest terminal requests.
    DELETE FROM analysis_requests
     WHERE rowid IN (
           SELECT generation.rowid FROM analysis_requests generation
                  INDEXED BY analysis_requests_terminal_generation
            WHERE generation.file_id = NEW.file_id
              AND generation.component = NEW.component
              AND generation.target_node_id = NEW.target_node_id
              AND generation.state IN ('ready', 'failed', 'cancelled')
            ORDER BY generation.updated_at_ms DESC, generation.request_id DESC
            LIMIT -1 OFFSET 20)
       AND +request_id <> NEW.request_id
       AND (+force_rebuild = 1
         OR NOT EXISTS (SELECT 1 FROM files
              WHERE files.id = analysis_requests.file_id
                AND files.size = analysis_requests.source_size
                AND files.mtime = analysis_requests.source_mtime)
         OR EXISTS (SELECT 1 FROM analysis_requests newer
                    INDEXED BY analysis_requests_terminal_generation
              WHERE newer.file_id = analysis_requests.file_id
                AND newer.component = analysis_requests.component
                AND newer.target_node_id = analysis_requests.target_node_id
                AND newer.state IN ('ready', 'failed', 'cancelled')
                AND newer.updated_at_ms >= analysis_requests.updated_at_ms
                AND +newer.force_rebuild = 0
                AND (newer.updated_at_ms > analysis_requests.updated_at_ms
                  OR newer.request_id > analysis_requests.request_id)));
    -- The window is the next 64 requests after the cursor. A full window
    -- moves the cursor to its 64th request, and a short one wraps it to ''.
    UPDATE analysis_history_sweep
       SET window_after = after_request_id,
           window_through = COALESCE(
             (SELECT request_id FROM analysis_requests
               WHERE request_id > analysis_history_sweep.after_request_id
               ORDER BY request_id LIMIT 1 OFFSET 63),
             (SELECT request_id FROM analysis_requests
               WHERE request_id > analysis_history_sweep.after_request_id
               ORDER BY request_id DESC LIMIT 1)),
           after_request_id = COALESCE(
             (SELECT request_id FROM analysis_requests
               WHERE request_id > analysis_history_sweep.after_request_id
               ORDER BY request_id LIMIT 1 OFFSET 63), '')
     WHERE id = 1;
    -- The window's requests older than 30 days that the rule allows, found
    -- by primary key: the unary plus keeps the state, age and rebuild terms
    -- off every other index.
    DELETE FROM analysis_requests
     WHERE request_id > (SELECT window_after FROM analysis_history_sweep WHERE id = 1)
       AND request_id <= (SELECT window_through FROM analysis_history_sweep WHERE id = 1)
       AND +state IN ('ready', 'failed', 'cancelled')
       AND +updated_at_ms < NEW.updated_at_ms - 2592000000
       AND request_id <> NEW.request_id
       AND (+force_rebuild = 1
         OR NOT EXISTS (SELECT 1 FROM files
              WHERE files.id = analysis_requests.file_id
                AND files.size = analysis_requests.source_size
                AND files.mtime = analysis_requests.source_mtime)
         OR EXISTS (SELECT 1 FROM analysis_requests newer
                    INDEXED BY analysis_requests_terminal_generation
              WHERE newer.file_id = analysis_requests.file_id
                AND newer.component = analysis_requests.component
                AND newer.target_node_id = analysis_requests.target_node_id
                AND newer.state IN ('ready', 'failed', 'cancelled')
                AND newer.updated_at_ms >= analysis_requests.updated_at_ms
                AND +newer.force_rebuild = 0
                AND (newer.updated_at_ms > analysis_requests.updated_at_ms
                  OR newer.request_id > analysis_requests.request_id)));
END;
-- next statement
CREATE TRIGGER job_dispatch_background_legacy_reject_command
AFTER INSERT ON background_job_lifecycle_commands WHEN NEW.operation = 'legacy_reject'
BEGIN
    UPDATE background_job_legacy SET state = 'failed', outcome = json_extract(NEW.request_json, '$.code'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE legacy_key = json_extract(NEW.request_json, '$.legacy_key') AND state = 'awaiting_import';
    DELETE FROM background_job_lifecycle_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_library_request_admitted
AFTER INSERT ON background_job_waiters WHEN NEW.request_scope = 'library'
    AND EXISTS (SELECT 1 FROM background_job_lifecycle_commands command WHERE command.operation = 'enqueue'
        AND json_extract(command.request_json, '$.request.scope') = NEW.request_scope
        AND json_extract(command.request_json, '$.request.request_id') = NEW.request_id)
BEGIN
    INSERT INTO background_library_requests(request_id, library_id, job_id, input_json)
    SELECT NEW.request_id, json_extract(command.request_json, '$.payload.library_id'), NEW.job_id,
        json_extract(command.request_json, '$.library_request')
    FROM background_job_lifecycle_commands command
    WHERE command.operation = 'enqueue'
        AND json_extract(command.request_json, '$.request.scope') = NEW.request_scope
        AND json_extract(command.request_json, '$.request.request_id') = NEW.request_id;
    SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM background_library_requests WHERE request_id = NEW.request_id)
        THEN RAISE(ABORT, 'library waiter requires durable intent') END;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_storage_domains_replace
AFTER INSERT ON background_job_resources_commands WHEN NEW.operation = 'storage_domains'
BEGIN
    DELETE FROM background_storage_domains WHERE NEW.result_json = 'true';
    INSERT INTO background_storage_domains(library_id, root_path, domain_id)
    SELECT json_extract(value, '$.library_id'), json_extract(value, '$.root_path'), json_extract(value, '$.domain_id')
    FROM json_each(NEW.request_json, '$.mappings') WHERE NEW.result_json = 'true';
    DELETE FROM background_job_resources_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_provider_budget_command
AFTER INSERT ON background_job_resources_commands WHEN NEW.operation = 'provider_budget'
BEGIN
    INSERT INTO background_provider_budgets(provider, interval_ms)
    SELECT json_extract(NEW.request_json, '$.provider'),
        CASE json_extract(NEW.request_json, '$.provider') WHEN 'tmdb' THEN 100 ELSE 2100 END
    WHERE json_extract(NEW.result_json, '$.outcome') IN ('charged','observed')
    ON CONFLICT(provider) DO NOTHING;
    UPDATE background_provider_budgets SET
        next_dispatch_ms = CASE json_extract(NEW.result_json, '$.outcome')
            WHEN 'charged' THEN json_extract(NEW.request_json, '$.now_ms') + interval_ms
            ELSE MAX(next_dispatch_ms, json_extract(NEW.request_json, '$.now_ms') + json_extract(NEW.request_json, '$.action.cooldown_ms')) END,
        interval_ms = CASE json_extract(NEW.result_json, '$.outcome') WHEN 'observed'
            THEN MAX(CASE provider WHEN 'tmdb' THEN 100 ELSE 2100 END,
                COALESCE(json_extract(NEW.request_json, '$.action.interval_ms'), interval_ms))
            ELSE interval_ms END
    WHERE provider = json_extract(NEW.request_json, '$.provider')
        AND json_extract(NEW.result_json, '$.outcome') IN ('charged','observed');
    DELETE FROM background_job_resources_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_subtitle_admitted
AFTER INSERT ON background_job_waiters WHEN NEW.request_scope = 'subtitle'
    AND EXISTS (SELECT 1 FROM background_job_lifecycle_commands command WHERE command.operation = 'enqueue'
        AND json_extract(command.request_json, '$.request.scope') = NEW.request_scope
        AND json_extract(command.request_json, '$.request.request_id') = NEW.request_id)
BEGIN
    UPDATE background_jobs SET
        failed_attempts = MIN(attempt_limit, MAX(0, (SELECT attempts FROM analysis_requests WHERE request_id = NEW.request_id))),
        state = CASE WHEN (SELECT attempts FROM analysis_requests WHERE request_id = NEW.request_id) >= attempt_limit THEN 'failed' ELSE state END,
        last_error_code = CASE WHEN (SELECT attempts FROM analysis_requests WHERE request_id = NEW.request_id) >= attempt_limit THEN 'attempt_limit' ELSE last_error_code END
    WHERE id = NEW.job_id AND kind = 'subtitle_extract' AND state = 'queued' AND fence = 0;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_subtitle_output
AFTER INSERT ON background_job_subtitle_commands WHEN NEW.operation = 'subtitle_output'
BEGIN
    INSERT INTO subtitle_source_publications(file_id,source_size,source_mtime,source_attestation,node_id,ordinal,kind,format,verdict,attempts,origin,sha256,bytes,published_at_ms)
    SELECT json_extract(NEW.request_json, '$.output.publication.file_id'), json_extract(NEW.request_json, '$.output.publication.source_size'),
        json_extract(NEW.request_json, '$.output.publication.source_mtime'), json_extract(NEW.request_json, '$.output.publication.source_attestation'),
        json_extract(NEW.request_json, '$.output.publication.node_id'), json_extract(NEW.request_json, '$.output.publication.ordinal'),
        json_extract(NEW.request_json, '$.output.publication.kind'), json_extract(NEW.request_json, '$.output.publication.format'),
        json_extract(NEW.request_json, '$.output.publication.verdict'), json_extract(NEW.request_json, '$.output.publication.attempts'),
        json_extract(NEW.request_json, '$.output.publication.origin'), json_extract(NEW.request_json, '$.output.publication.sha256'),
        json_extract(NEW.request_json, '$.output.publication.bytes'), json_extract(NEW.request_json, '$.output.publication.published_at_ms')
    WHERE NEW.result_json = 'true' AND json_extract(NEW.request_json, '$.output.kind') = 'representation'
    ON CONFLICT(file_id,source_size,source_mtime,node_id,ordinal,format) DO UPDATE SET
        source_attestation=excluded.source_attestation,kind=excluded.kind,verdict=excluded.verdict,attempts=excluded.attempts,
        origin=excluded.origin,sha256=excluded.sha256,bytes=excluded.bytes,published_at_ms=excluded.published_at_ms;
    UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.request_json, '$.output.result_key'),
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms'),
        owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL
    WHERE id = json_extract(NEW.request_json, '$.token.job_id') AND state = 'running'
        AND NEW.result_json = 'true' AND json_extract(NEW.request_json, '$.output.kind') = 'complete';
    UPDATE background_job_waiters SET state = 'succeeded',
        result_ref = json_extract(NEW.request_json, '$.output.result_key'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE job_id = json_extract(NEW.request_json, '$.token.job_id') AND request_scope = 'subtitle'
        AND state = 'pending' AND NEW.result_json = 'true'
        AND json_extract(NEW.request_json, '$.output.kind') = 'complete';
    DELETE FROM background_job_subtitle_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_publish_artwork_command
AFTER INSERT ON background_job_artwork_commands WHEN NEW.operation = 'publish_artwork'
BEGIN
    INSERT INTO background_artwork_locations(artifact_key,node_id,spec_json,blob_sha256,bytes,built_by_node_id,built_at_ms,verified_at_ms)
    SELECT json_extract(NEW.request_json,'$.location.artifact_key'),json_extract(NEW.request_json,'$.token.node_id'),
        json_extract(NEW.request_json,'$.location.spec'),json_extract(NEW.request_json,'$.location.blob_sha256'),
        json_extract(NEW.request_json,'$.location.bytes'),json_extract(NEW.request_json,'$.location.built_by_node_id'),
        json_extract(NEW.request_json,'$.location.built_at_ms'),json_extract(NEW.request_json,'$.now_ms')
    WHERE json_extract(NEW.result_json,'$.outcome') = 'published'
    ON CONFLICT(artifact_key,node_id) DO UPDATE SET verified_at_ms = excluded.verified_at_ms, spec_json = excluded.spec_json;

    UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json,'$.result_ref'),
        owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id = json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome') = 'published';

    UPDATE background_job_waiters SET state = CASE
        WHEN deadline_ms <= json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled'
        WHEN target_node_id IS NULL OR target_node_id = json_extract(NEW.request_json,'$.token.node_id') THEN 'succeeded'
        ELSE 'awaiting_hydration' END,
        result_ref = json_extract(NEW.result_json,'$.result_ref'), updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id = json_extract(NEW.result_json,'$.job_id') AND state = 'pending'
        AND json_extract(NEW.result_json,'$.outcome') = 'published';

    UPDATE background_job_waiters SET state = 'succeeded', result_ref = json_extract(NEW.result_json,'$.result_ref'),
        updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE state = 'awaiting_hydration' AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json,'$.now_ms'))
        AND target_node_id = json_extract(NEW.request_json,'$.token.node_id')
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref,'$.artifact_kind') END = 'artwork'
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref,'$.artifact_key') END = json_extract(NEW.request_json,'$.location.artifact_key')
        AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_artwork_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_artwork_retention
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
CREATE TRIGGER job_dispatch_background_job_publish_transcode_command
AFTER INSERT ON background_job_transcode_commands WHEN NEW.operation = 'publish_transcode'
BEGIN
    INSERT INTO background_transcode_artifacts(recipe_hash,manifest_digest,file_id,source_size,source_mtime,recipe_version,built_by_node_id,built_at_ms)
    SELECT json_extract(NEW.request_json,'$.output.recipe_hash'), json_extract(NEW.request_json,'$.output.manifest_digest'),
        json_extract(job.payload_json,'$.file_id'), json_extract(job.payload_json,'$.source_size'),
        json_extract(job.payload_json,'$.source_mtime'), json_extract(NEW.request_json,'$.output.recipe_version'),
        json_extract(NEW.request_json,'$.token.node_id'), json_extract(NEW.request_json,'$.now_ms')
    FROM background_jobs job WHERE job.id = json_extract(NEW.result_json,'$.job_id')
        AND job.kind = 'transcode_prepare' AND json_extract(NEW.result_json,'$.outcome') = 'published'
    ON CONFLICT(recipe_hash,manifest_digest) DO NOTHING;

    INSERT INTO transcode_cache_recipes (recipe_hash, file_id, recipe_version, created_at)
    SELECT json_extract(NEW.request_json, '$.output.recipe_hash'),
        COALESCE(json_extract(job.payload_json, '$.file_id'),
          (SELECT file_id FROM background_transcode_artifacts WHERE recipe_hash = json_extract(NEW.request_json,'$.output.recipe_hash')
            AND manifest_digest = json_extract(NEW.request_json,'$.output.manifest_digest'))),
        json_extract(NEW.request_json, '$.output.recipe_version'),
        json_extract(NEW.request_json, '$.now_ms') / 1000
    FROM background_jobs job WHERE job.id = json_extract(NEW.result_json, '$.job_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'published'
    ON CONFLICT(recipe_hash) DO NOTHING;

    UPDATE offline_packages SET actual_bytes = actual_bytes + (
        json_extract(NEW.request_json, '$.output.bytes') - json_extract(NEW.request_json, '$.output.expected_previous_bytes')),
        updated_at = json_extract(NEW.request_json, '$.now_ms') / 1000
    WHERE state = 'ready' AND recipe_hash = json_extract(NEW.request_json, '$.output.recipe_hash')
        AND node_id = json_extract(NEW.request_json, '$.token.node_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'published'
        AND json_extract(NEW.request_json, '$.output.expected_previous_bytes') IS NOT NULL
        AND EXISTS (SELECT 1 FROM transcode_cache_locations location
            WHERE location.recipe_hash = offline_packages.recipe_hash
              AND location.node_id = offline_packages.node_id AND location.storage_class = 'local'
              AND location.relative_dir = json_extract(NEW.request_json, '$.output.relative_dir')
              AND location.complete = 1 AND location.manifest_digest IS NULL
              AND location.bytes = json_extract(NEW.request_json, '$.output.expected_previous_bytes'));

    INSERT INTO transcode_cache_locations (
        recipe_hash, node_id, storage_class, relative_dir, bytes, complete,
        manifest_digest, scrub_object_index, publication_generation,
        last_used_at, last_seen_at, storage_id, generation_id)
    SELECT json_extract(NEW.request_json, '$.output.recipe_hash'),
        json_extract(NEW.request_json, '$.token.node_id'), 'local',
        json_extract(NEW.request_json, '$.output.relative_dir'),
        json_extract(NEW.request_json, '$.output.bytes'), 1,
        json_extract(NEW.request_json, '$.output.manifest_digest'), 0, 1,
        json_extract(NEW.request_json, '$.now_ms') / 1000,
        json_extract(NEW.request_json, '$.now_ms') / 1000,
        'node:' || json_extract(NEW.request_json, '$.token.node_id') || ':cache',
        json_extract(NEW.request_json, '$.output.relative_dir')
    WHERE json_extract(NEW.result_json, '$.outcome') = 'published'
    ON CONFLICT(recipe_hash, node_id, storage_class) DO UPDATE SET
        relative_dir = excluded.relative_dir, storage_id = excluded.storage_id,
        generation_id = excluded.generation_id, bytes = excluded.bytes, complete = 1,
        publication_generation = transcode_cache_locations.publication_generation + 1,
        manifest_digest = excluded.manifest_digest, scrub_object_index = 0,
        last_seen_at = MAX(transcode_cache_locations.last_seen_at, excluded.last_seen_at);

    UPDATE background_jobs SET state = 'succeeded',
        result_ref = json_extract(NEW.result_json, '$.result_ref'),
        owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id = json_extract(NEW.result_json, '$.job_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'published';

    UPDATE background_job_waiters SET state = CASE
        WHEN deadline_ms <= json_extract(NEW.request_json, '$.now_ms') THEN 'cancelled'
        WHEN target_node_id IS NULL OR target_node_id = json_extract(NEW.request_json, '$.token.node_id')
            THEN 'succeeded' ELSE 'awaiting_hydration' END,
        result_ref = json_extract(NEW.result_json, '$.result_ref'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE job_id = json_extract(NEW.result_json, '$.job_id') AND state = 'pending'
        AND json_extract(NEW.result_json, '$.outcome') = 'published';
    UPDATE background_job_waiters SET state = 'succeeded', result_ref = json_extract(NEW.result_json,'$.result_ref'),
        updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE state = 'awaiting_hydration' AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json,'$.now_ms'))
        AND target_node_id = json_extract(NEW.request_json,'$.token.node_id')
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref,'$.recipe_hash') END = json_extract(NEW.request_json,'$.output.recipe_hash')
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref,'$.manifest_digest') END = json_extract(NEW.request_json,'$.output.manifest_digest')
        AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_transcode_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_transcode_artifacts_retention
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
CREATE TRIGGER job_dispatch_background_transcode_artifacts_legacy_proof
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
DROP TRIGGER background_prediction_retired;
-- next statement
CREATE TRIGGER background_prediction_retired
AFTER UPDATE OF state ON background_predictions WHEN OLD.state = 'pending' AND NEW.state = 'retired'
BEGIN
    UPDATE analysis_requests SET state = 'cancelled', cancel_requested = 1,
        last_error_code = 'prediction_expired', updated_at_ms = NEW.updated_at_ms
    WHERE request_id = NEW.request_id AND state IN ('queued','running','submitted');
    INSERT INTO background_job_waiter_cancel_commands(id,operation,request_json,result_json)
    SELECT 'prediction-cancel:' || NEW.request_id, 'cancel_waiter',
        json_object('scope',request_scope,'request_id',request_id,'now_ms',NEW.updated_at_ms),
        json_object('job_id',job_id,'cancelled',json('true'))
    FROM background_job_waiters WHERE request_scope IN ('analysis','subtitle')
        AND request_id = NEW.request_id AND state IN ('pending','awaiting_hydration');
END;
-- next statement
-- Recreate the later UPDATE triggers in their inherited order.
DROP TRIGGER IF EXISTS background_prediction_adopted;
-- next statement
CREATE TRIGGER background_prediction_adopted
AFTER UPDATE OF state ON background_predictions WHEN OLD.state = 'pending' AND NEW.state = 'adopted'
BEGIN
    UPDATE background_job_waiters SET deadline_ms = NULL
    WHERE request_scope = 'subtitle' AND request_id = NEW.request_id AND state = 'pending';
END;
-- next statement
CREATE TRIGGER job_dispatch_background_prediction_upkeep
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
BEGIN
    UPDATE background_predictions SET state = 'retired', updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE state = 'pending' AND expires_ms <= json_extract(NEW.request_json,'$.now_ms');
    DELETE FROM background_predictions WHERE request_id IN (
        SELECT request_id FROM background_predictions
        WHERE state <> 'pending' AND updated_at_ms <= json_extract(NEW.request_json,'$.now_ms') - 604800000
        ORDER BY updated_at_ms, request_id LIMIT 128);
END;
-- next statement
CREATE TRIGGER job_dispatch_background_predictions_sync
AFTER INSERT ON background_job_predictions_commands WHEN NEW.operation = 'sync_predictions'
BEGIN
    UPDATE background_predictions SET state = 'retired', updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE state = 'pending' AND (expires_ms <= json_extract(NEW.request_json,'$.now_ms')
        OR NOT EXISTS (SELECT 1 FROM files WHERE id = background_predictions.file_id
            AND size = json_extract(background_predictions.request_json,'$.source_size')
            AND mtime = json_extract(background_predictions.request_json,'$.source_mtime')) OR NOT EXISTS (
        SELECT 1 FROM json_each(NEW.request_json,'$.requests') wanted
        WHERE json_extract(wanted.value,'$.request_id') = background_predictions.request_id));

    INSERT INTO background_predictions(request_id,file_id,request_json,expires_ms,state,created_at_ms,updated_at_ms)
    SELECT json_extract(wanted.value,'$.request_id'), json_extract(wanted.value,'$.file_id'), wanted.value,
        json_extract(NEW.request_json,'$.now_ms') + 86400000, 'pending',
        json_extract(NEW.request_json,'$.now_ms'), json_extract(NEW.request_json,'$.now_ms')
    FROM json_each(NEW.request_json,'$.requests') wanted
    WHERE EXISTS (SELECT 1 FROM files WHERE id = json_extract(wanted.value,'$.file_id')
        AND size = json_extract(wanted.value,'$.source_size') AND mtime = json_extract(wanted.value,'$.source_mtime'))
    AND NOT EXISTS (SELECT 1 FROM background_predictions prior WHERE prior.request_id = json_extract(wanted.value,'$.request_id'))
    AND NOT EXISTS (SELECT 1 FROM analysis_requests prior WHERE prior.request_id = json_extract(wanted.value,'$.request_id'))
    AND NOT EXISTS (SELECT 1 FROM analysis_requests prior
        WHERE prior.file_id = json_extract(wanted.value,'$.file_id')
          AND prior.source_size = json_extract(wanted.value,'$.source_size') AND prior.source_mtime = json_extract(wanted.value,'$.source_mtime')
          AND prior.component = json_extract(wanted.value,'$.component') AND prior.pipeline_version = json_extract(wanted.value,'$.pipeline_version')
          AND prior.state IN ('queued','running','submitted','ready'))
    LIMIT MAX(0, MIN(512 - (SELECT COUNT(*) FROM background_predictions),
        64 - (SELECT COUNT(*) FROM background_predictions WHERE state = 'pending')
           - (SELECT COUNT(*) FROM background_job_waiters WHERE request_scope IN ('automatic:transcode','automatic:transcode-repair','automatic:hot-copy')
               AND state IN ('pending','awaiting_hydration') AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json,'$.now_ms')))))
    ON CONFLICT DO NOTHING;

    -- Cancel only the automatic encoding interest. Offline/foreground waiters
    -- on the same computation continue to own their work independently.
    INSERT INTO background_job_waiter_cancel_commands(id,operation,request_json,result_json)
    SELECT 'prediction-transcode:' || waiter.request_id, 'cancel_waiter',
        json_object('scope',waiter.request_scope,'request_id',waiter.request_id,'now_ms',json_extract(NEW.request_json,'$.now_ms')),
        json_object('job_id',waiter.job_id,'cancelled',json('true'))
    FROM background_job_waiters waiter JOIN background_jobs job ON job.id = waiter.job_id
    WHERE waiter.request_scope IN ('automatic:transcode','automatic:transcode-repair')
      AND waiter.state = 'pending' AND NOT EXISTS (SELECT 1 FROM json_each(NEW.request_json,'$.desired_files') wanted
        WHERE wanted.value = json_extract(job.payload_json,'$.file_id'));

    UPDATE job_leases SET revision = json_extract(NEW.request_json,'$.replacement.revision'),
        expires_at_ms = json_extract(NEW.request_json,'$.replacement.expires_at_unix_ms')
    WHERE resource = json_extract(NEW.request_json,'$.lease.resource');
    DELETE FROM background_job_predictions_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_publish_embedding_command
AFTER INSERT ON background_job_analysis_commands WHEN NEW.operation = 'publish_embedding'
BEGIN
    -- Vectors are a bounded rebuildable cache, never catalogue identity.
    -- Each serving node retains its prior local generation during replacement.
    DELETE FROM background_embeddings WHERE (item_id,model_digest) IN (
        SELECT item_id,model_digest FROM background_embeddings
        WHERE (SELECT COUNT(*) FROM background_embeddings) >= 200000
          AND NOT EXISTS (SELECT 1 FROM background_embeddings current
            WHERE current.item_id = json_extract(NEW.request_json,'$.artifact.item_id')
              AND current.model_digest = json_extract(NEW.request_json,'$.model_digest'))
          AND json_extract(NEW.result_json,'$.outcome') = 'published'
        ORDER BY built_at_ms,item_id,model_digest LIMIT 1
    );
    INSERT INTO background_embeddings(item_id,model_digest,content_digest,artifact_json,built_by_node_id,built_at_ms)
    SELECT json_extract(NEW.request_json,'$.artifact.item_id'), json_extract(NEW.request_json,'$.model_digest'),
        json_extract(NEW.request_json,'$.artifact.content_digest'), json_extract(NEW.request_json,'$.artifact'),
        json_extract(NEW.request_json,'$.token.node_id'),json_extract(NEW.request_json,'$.now_ms')
    WHERE json_extract(NEW.result_json,'$.outcome') = 'published'
    ON CONFLICT(item_id,model_digest) DO UPDATE SET content_digest = excluded.content_digest,
        artifact_json = excluded.artifact_json,built_by_node_id = excluded.built_by_node_id,built_at_ms = excluded.built_at_ms;
    UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json,'$.result_ref'),
        owner_node_id = NULL,owner_boot_id = NULL,claim_id = NULL,lease_expires_ms = NULL,
        revision = revision + 1,updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id = json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome') = 'published';
    UPDATE background_job_waiters SET state = CASE WHEN deadline_ms <= json_extract(NEW.request_json,'$.now_ms')
        THEN 'cancelled' ELSE 'succeeded' END, result_ref = json_extract(NEW.result_json,'$.result_ref'),
        updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id = json_extract(NEW.result_json,'$.job_id') AND state = 'pending'
        AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_analysis_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_publish_probe_command
AFTER INSERT ON background_job_analysis_commands WHEN NEW.operation = 'publish_probe'
BEGIN
    UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json,'$.result_ref'),
        owner_node_id = NULL,owner_boot_id = NULL,claim_id = NULL,lease_expires_ms = NULL,
        revision = revision + 1,updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id = json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome') = 'published';
    UPDATE background_job_waiters SET state = CASE WHEN deadline_ms <= json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled' ELSE 'succeeded' END,
        result_ref = 'probe:' || job_id, updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id = json_extract(NEW.result_json,'$.job_id') AND state = 'pending' AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_analysis_commands WHERE id = NEW.id;
END;
-- next statement
DROP TRIGGER background_transcode_producer_recorded;
-- next statement
-- Both paths use one reader so an absent envelope cannot clear the other
-- path's producer payload.
CREATE TRIGGER background_transcode_producer_recorded
AFTER INSERT ON background_transcode_artifacts WHEN NEW.producer_payload IS NULL
BEGIN
    UPDATE background_transcode_artifacts SET producer_payload = (
        SELECT job.payload_json FROM (
          SELECT operation, request_json, result_json FROM background_job_commands
          UNION ALL
          SELECT operation, request_json, result_json FROM background_job_transcode_commands
        ) command JOIN background_jobs job
          ON job.id = json_extract(command.request_json,'$.token.job_id')
        WHERE command.operation = 'publish_transcode' AND job.kind = 'transcode_prepare' AND job.payload_version = 1
          AND json_extract(command.result_json,'$.outcome') = 'published'
          AND json_extract(command.request_json,'$.output.recipe_hash') = NEW.recipe_hash
          AND json_extract(command.request_json,'$.output.manifest_digest') = NEW.manifest_digest LIMIT 1)
    WHERE recipe_hash = NEW.recipe_hash AND manifest_digest = NEW.manifest_digest;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_transcode_producer_backfill
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
CREATE TRIGGER job_dispatch_background_job_verify_transcode_command
AFTER INSERT ON background_job_transcode_commands WHEN NEW.operation = 'verify_transcode'
BEGIN
    INSERT INTO background_artifact_repairs(id,original_key,target_node_id,location_generation,artifact_key,producer_payload,phase,created_at_ms,updated_at_ms,expires_ms)
    SELECT json_extract(NEW.request_json,'$.token.job_id'),json_extract(NEW.request_json,'$.artifact_key'),
        json_extract(NEW.request_json,'$.token.node_id'),json_extract(NEW.request_json,'$.location_generation'),
        json_extract(NEW.request_json,'$.artifact_key'),
        (SELECT producer_payload FROM background_transcode_artifacts WHERE recipe_hash = json_extract(NEW.request_json,'$.recipe_hash')
          AND manifest_digest = json_extract(NEW.request_json,'$.manifest_digest')),
        'copy',json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms') + 604800000
    WHERE json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0
      AND (SELECT COUNT(*) FROM background_artifact_repairs) < 4096
    ON CONFLICT(original_key,target_node_id,location_generation) DO NOTHING;
    UPDATE offline_packages SET state = 'failed',phase = 'integrity',error_code = 'cache_integrity',
        error_message = 'Prepared media failed its generation integrity check.',updated_at = json_extract(NEW.request_json,'$.now_ms') / 1000
    WHERE node_id = json_extract(NEW.request_json,'$.token.node_id') AND recipe_hash = json_extract(NEW.request_json,'$.recipe_hash')
      AND state = 'ready' AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0;
    DELETE FROM cache_consumer_pins WHERE EXISTS (SELECT 1 FROM transcode_cache_locations location
        WHERE location.recipe_hash = json_extract(NEW.request_json,'$.recipe_hash') AND location.node_id = json_extract(NEW.request_json,'$.token.node_id')
          AND location.storage_class = 'local' AND location.relative_dir = json_extract(NEW.request_json,'$.relative_dir')
          AND cache_consumer_pins.storage_id = location.storage_id AND cache_consumer_pins.recipe_hash = location.recipe_hash
          AND cache_consumer_pins.generation_id = location.generation_id)
      AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0;
    DELETE FROM transcode_cache_locations WHERE recipe_hash = json_extract(NEW.request_json,'$.recipe_hash')
      AND node_id = json_extract(NEW.request_json,'$.token.node_id') AND storage_class = 'local'
      AND relative_dir = json_extract(NEW.request_json,'$.relative_dir') AND manifest_digest = json_extract(NEW.request_json,'$.manifest_digest')
      AND publication_generation = json_extract(NEW.request_json,'$.publication_generation')
      AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0;
    DELETE FROM transcode_cache_recipes WHERE recipe_hash = json_extract(NEW.request_json,'$.recipe_hash')
      AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations WHERE recipe_hash = transcode_cache_recipes.recipe_hash)
      AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0;
    UPDATE transcode_cache_locations SET last_seen_at = json_extract(NEW.request_json,'$.now_ms') / 1000,
        scrub_object_index = json_extract(NEW.request_json,'$.next_object_index')
    WHERE recipe_hash = json_extract(NEW.request_json,'$.recipe_hash') AND node_id = json_extract(NEW.request_json,'$.token.node_id')
      AND storage_class = 'local' AND relative_dir = json_extract(NEW.request_json,'$.relative_dir')
      AND manifest_digest = json_extract(NEW.request_json,'$.manifest_digest')
      AND publication_generation = json_extract(NEW.request_json,'$.publication_generation')
      AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 1;
    UPDATE background_jobs SET state = 'succeeded',result_ref = json_extract(NEW.result_json,'$.result_ref'),
        last_error_code = CASE WHEN json_extract(NEW.request_json,'$.valid') = 0 AND NOT EXISTS (
            SELECT 1 FROM background_artifact_repairs WHERE original_key = json_extract(NEW.request_json,'$.artifact_key')
              AND target_node_id = json_extract(NEW.request_json,'$.token.node_id')
              AND location_generation = json_extract(NEW.request_json,'$.location_generation')) THEN 'repair_capacity' ELSE NULL END,
        owner_node_id = NULL,owner_boot_id = NULL,claim_id = NULL,lease_expires_ms = NULL,
        revision = revision + 1,updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id = json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome') = 'published';
    UPDATE background_job_waiters SET state = CASE WHEN deadline_ms <= json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled' ELSE 'succeeded' END,
        result_ref = json_extract(NEW.result_json,'$.result_ref'),updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id = json_extract(NEW.result_json,'$.job_id') AND state = 'pending' AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_transcode_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_artifact_repair_admitted
AFTER INSERT ON background_job_waiters
WHEN NEW.request_scope = 'artifact-repair' AND EXISTS (SELECT 1 FROM background_job_lifecycle_commands command
    WHERE command.operation = 'enqueue' AND json_type(command.request_json,'$.repair_id') = 'text'
      AND json_extract(command.request_json,'$.request.request_id') = NEW.request_id)
BEGIN
    UPDATE background_artifact_repairs SET phase = CASE phase WHEN 'copy' THEN 'copying' WHEN 'build' THEN 'building' WHEN 'deliver' THEN 'delivering' END,
        job_id = NEW.job_id,updated_at_ms = NEW.created_at_ms
    WHERE id = (SELECT json_extract(request_json,'$.repair_id') FROM background_job_lifecycle_commands
        WHERE operation = 'enqueue' AND json_extract(request_json,'$.request.request_id') = NEW.request_id)
      AND phase IN ('copy','build','deliver');
END;
-- next statement
CREATE TRIGGER job_dispatch_background_artifact_repair_advance
BEFORE INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
CREATE TRIGGER job_dispatch_background_job_verify_artwork_command
AFTER INSERT ON background_job_artwork_commands WHEN NEW.operation = 'verify_artwork'
BEGIN
    INSERT INTO background_artifact_repairs(id,original_key,target_node_id,location_generation,artifact_key,producer_payload,phase,created_at_ms,updated_at_ms,expires_ms)
    SELECT json_extract(NEW.request_json,'$.token.job_id'),json_extract(NEW.request_json,'$.artifact_key'),
        json_extract(NEW.request_json,'$.token.node_id'),json_extract(NEW.request_json,'$.location_generation'),
        json_extract(NEW.request_json,'$.artifact_key'),json_extract(NEW.request_json,'$.producer_payload'),
        'copy',json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms') + 604800000
    WHERE json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 0
      AND (SELECT COUNT(*) FROM background_artifact_repairs) < 4096
    ON CONFLICT(original_key,target_node_id,location_generation) DO NOTHING;
    DELETE FROM background_artwork_locations WHERE artifact_key = json_extract(NEW.request_json,'$.location.artifact_key')
      AND node_id = json_extract(NEW.request_json,'$.token.node_id') AND json_extract(NEW.result_json,'$.outcome') = 'published'
      AND json_extract(NEW.request_json,'$.valid') = 0;
    UPDATE background_artwork_locations SET verified_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE artifact_key = json_extract(NEW.request_json,'$.location.artifact_key') AND node_id = json_extract(NEW.request_json,'$.token.node_id')
      AND json_extract(NEW.result_json,'$.outcome') = 'published' AND json_extract(NEW.request_json,'$.valid') = 1;
    UPDATE background_jobs SET state = 'succeeded',result_ref = json_extract(NEW.result_json,'$.result_ref'),
        last_error_code = CASE WHEN json_extract(NEW.request_json,'$.valid') = 0 AND NOT EXISTS (
            SELECT 1 FROM background_artifact_repairs WHERE original_key = json_extract(NEW.request_json,'$.artifact_key')
              AND target_node_id = json_extract(NEW.request_json,'$.token.node_id')
              AND location_generation = json_extract(NEW.request_json,'$.location_generation')) THEN 'repair_capacity' ELSE NULL END,
        owner_node_id = NULL,owner_boot_id = NULL,claim_id = NULL,lease_expires_ms = NULL,
        revision = revision + 1,updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE id = json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome') = 'published';
    UPDATE background_job_waiters SET state = CASE WHEN deadline_ms <= json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled' ELSE 'succeeded' END,
        result_ref = json_extract(NEW.result_json,'$.result_ref'),updated_at_ms = json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id = json_extract(NEW.result_json,'$.job_id') AND state = 'pending' AND json_extract(NEW.result_json,'$.outcome') = 'published';
    DELETE FROM background_job_artwork_commands WHERE id = NEW.id;
END;
-- next statement
DROP TRIGGER background_artifact_repair_stopped;
-- next statement
CREATE TRIGGER background_artifact_repair_stopped
AFTER UPDATE OF phase ON background_artifact_repairs WHEN (NEW.phase = 'failed' AND OLD.phase IN ('copying','building','delivering')) OR (NEW.phase = 'build' AND OLD.phase = 'copying')
BEGIN
    INSERT INTO background_job_waiter_cancel_commands(id,operation,request_json,result_json)
    SELECT 'repair-stop:' || NEW.id,'cancel_waiter',json_object('scope',waiter.request_scope,'request_id',waiter.request_id,'now_ms',NEW.updated_at_ms),
      json_object('job_id',waiter.job_id,'cancelled',json('true'))
    FROM background_job_waiters waiter WHERE waiter.request_scope = 'artifact-repair'
      AND waiter.request_id = NEW.id || ':' || CASE OLD.phase WHEN 'copying' THEN 'copy' WHEN 'building' THEN 'build' ELSE 'deliver' END
      AND waiter.state IN ('pending','awaiting_hydration');
END;
-- next statement
CREATE TRIGGER job_dispatch_background_analysis_viewer_join
AFTER INSERT ON background_job_viewers_commands WHEN NEW.operation = 'join_analysis_viewer'
BEGIN
    INSERT INTO background_job_waiters (
        request_scope, request_id, request_digest, job_id, consumer_kind,
        consumer_ref, priority, state, target_node_id, deadline_ms,
        receipt_expires_ms, created_at_ms, updated_at_ms)
    SELECT 'playback-analysis', json_extract(NEW.request_json, '$.consumer_id'),
        request.requested_generation,
        CASE WHEN request.state = 'submitted' THEN
            (SELECT job_id FROM background_job_waiters
                WHERE request_scope = 'analysis' AND request_id = request.request_id)
            ELSE request.request_id END,
        CASE WHEN request.state = 'submitted' THEN 'playback_fragment'
            ELSE 'playback_analysis' END,
        json_object('user_id', json_extract(NEW.request_json, '$.user_id'),
            'playback_id', json_extract(NEW.request_json, '$.playback_id'),
            'file_id', request.file_id, 'analysis_request_id', request.request_id),
        3, 'pending', request.target_node_id,
        json_extract(NEW.request_json, '$.now_ms') + 120000,
        json_extract(NEW.request_json, '$.now_ms') + 604800000,
        json_extract(NEW.request_json, '$.now_ms'), json_extract(NEW.request_json, '$.now_ms')
    FROM analysis_requests request JOIN files file ON file.id = request.file_id
        AND file.size = request.source_size AND file.mtime = request.source_mtime
    WHERE request.request_id = json_extract(NEW.request_json, '$.analysis_request_id')
        AND request.component = 'fragment_index'
        AND request.pipeline_version = json_extract(NEW.request_json, '$.pipeline_version')
        AND request.video_identity = json_extract(NEW.request_json, '$.video_identity')
        AND request.requested_generation = json_extract(NEW.request_json, '$.requested_generation')
        AND request.target_node_id = json_extract(NEW.request_json, '$.target_node_id')
        AND request.state IN ('queued','running','submitted')
        AND (request.state != 'submitted' OR EXISTS (
            SELECT 1 FROM background_job_waiters
            WHERE request_scope = 'analysis' AND request_id = request.request_id))
    ON CONFLICT(request_scope, request_id) DO UPDATE SET
        state = CASE WHEN background_job_waiters.state = 'cancelled'
            THEN 'pending' ELSE background_job_waiters.state END,
        job_id = CASE WHEN background_job_waiters.state = 'cancelled'
            THEN excluded.job_id ELSE background_job_waiters.job_id END,
        consumer_kind = CASE WHEN background_job_waiters.state = 'cancelled'
            THEN excluded.consumer_kind ELSE background_job_waiters.consumer_kind END,
        deadline_ms = CASE WHEN background_job_waiters.updated_at_ms <=
            json_extract(NEW.request_json, '$.now_ms') - 30000
            AND background_job_waiters.state IN ('pending','awaiting_hydration','cancelled')
            OR background_job_waiters.state = 'cancelled'
            THEN json_extract(NEW.request_json, '$.now_ms') + 120000
            ELSE background_job_waiters.deadline_ms END,
        updated_at_ms = CASE WHEN background_job_waiters.updated_at_ms <=
            json_extract(NEW.request_json, '$.now_ms') - 30000
            AND background_job_waiters.state IN ('pending','awaiting_hydration','cancelled')
            OR background_job_waiters.state = 'cancelled'
            THEN json_extract(NEW.request_json, '$.now_ms')
            ELSE background_job_waiters.updated_at_ms END;

    UPDATE analysis_requests SET priority = 'foreground', trigger = 'playback',
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE request_id = json_extract(NEW.request_json, '$.analysis_request_id')
        AND state IN ('queued','running') AND force_rebuild = 0
        AND EXISTS (SELECT 1 FROM background_job_waiters waiter
            WHERE waiter.request_scope = 'playback-analysis'
              AND waiter.request_id = json_extract(NEW.request_json, '$.consumer_id')
              AND waiter.job_id = analysis_requests.request_id
              AND waiter.state = 'pending'
              AND waiter.deadline_ms > json_extract(NEW.request_json, '$.now_ms'));

    UPDATE background_jobs SET priority = 3
    WHERE id = (SELECT job_id FROM background_job_waiters
        WHERE request_scope = 'playback-analysis'
          AND request_id = json_extract(NEW.request_json, '$.consumer_id'))
      AND kind = 'fragment_index_build' AND state IN ('queued','running')
      AND EXISTS (SELECT 1 FROM background_job_waiters waiter
          WHERE waiter.job_id = background_jobs.id
            AND waiter.consumer_kind = 'playback_fragment'
            AND waiter.state = 'pending'
            AND waiter.deadline_ms > json_extract(NEW.request_json, '$.now_ms'));

    UPDATE background_jobs SET priority = 3
    WHERE kind = 'artifact_hydrate' AND state IN ('queued','running')
      AND EXISTS (SELECT 1 FROM background_job_waiters delivery
          JOIN background_job_waiters viewer ON viewer.job_id = delivery.consumer_ref
            AND viewer.target_node_id = delivery.target_node_id
          WHERE delivery.job_id = background_jobs.id
            AND delivery.consumer_kind = 'background_delivery'
            AND viewer.request_scope = 'playback-analysis'
            AND viewer.request_id = json_extract(NEW.request_json, '$.consumer_id')
            AND viewer.state IN ('pending','awaiting_hydration')
            AND viewer.deadline_ms > json_extract(NEW.request_json, '$.now_ms'));

    DELETE FROM background_job_viewers_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_artifact_viewer_join
AFTER INSERT ON background_job_viewers_commands WHEN NEW.operation = 'join_artifact_viewer'
BEGIN
    INSERT INTO background_job_waiters (
        request_scope, request_id, request_digest, job_id, consumer_kind,
        consumer_ref, priority, state, target_node_id, deadline_ms,
        receipt_expires_ms, created_at_ms, updated_at_ms)
    SELECT 'playback-artifact', json_extract(NEW.request_json, '$.consumer_id'),
        json_extract(NEW.request_json, '$.cache_key'), job.id, 'playback_fragment',
        json_object('user_id', json_extract(NEW.request_json, '$.user_id'),
            'playback_id', json_extract(NEW.request_json, '$.playback_id'),
            'file_id', json_extract(NEW.request_json, '$.file_id')),
        3, 'pending', json_extract(NEW.request_json, '$.target_node_id'),
        json_extract(NEW.request_json, '$.now_ms') + 120000,
        json_extract(NEW.request_json, '$.now_ms') + 604800000,
        json_extract(NEW.request_json, '$.now_ms'), json_extract(NEW.request_json, '$.now_ms')
    FROM background_jobs job JOIN background_job_waiters target
        ON target.job_id = job.id
        AND target.target_node_id = json_extract(NEW.request_json, '$.target_node_id')
        AND target.state IN ('pending','awaiting_hydration')
    WHERE job.kind = 'fragment_index_build'
        AND job.dedupe_key = 'fragment:' || json_extract(NEW.request_json, '$.cache_key')
        AND json_extract(job.payload_json, '$.file_id') = json_extract(NEW.request_json, '$.file_id')
        AND job.state IN ('queued','running')
    LIMIT 1
    ON CONFLICT(request_scope, request_id) DO UPDATE SET
        state = CASE WHEN background_job_waiters.state = 'cancelled'
            OR background_job_waiters.job_id != excluded.job_id
            THEN 'pending' ELSE background_job_waiters.state END,
        job_id = CASE WHEN background_job_waiters.state = 'cancelled'
            OR background_job_waiters.job_id != excluded.job_id
            THEN excluded.job_id ELSE background_job_waiters.job_id END,
        deadline_ms = CASE WHEN background_job_waiters.updated_at_ms <=
            json_extract(NEW.request_json, '$.now_ms') - 30000
            OR background_job_waiters.state = 'cancelled'
            OR background_job_waiters.job_id != excluded.job_id
            THEN json_extract(NEW.request_json, '$.now_ms') + 120000
            ELSE background_job_waiters.deadline_ms END,
        updated_at_ms = CASE WHEN background_job_waiters.updated_at_ms <=
            json_extract(NEW.request_json, '$.now_ms') - 30000
            OR background_job_waiters.state = 'cancelled'
            OR background_job_waiters.job_id != excluded.job_id
            THEN json_extract(NEW.request_json, '$.now_ms')
            ELSE background_job_waiters.updated_at_ms END;

    UPDATE background_jobs SET priority = 3
    WHERE id = (SELECT job_id FROM background_job_waiters
        WHERE request_scope = 'playback-artifact'
          AND request_id = json_extract(NEW.request_json, '$.consumer_id'))
      AND kind = 'fragment_index_build' AND state IN ('queued','running');
    UPDATE background_jobs SET priority = 3
    WHERE kind = 'artifact_hydrate' AND state IN ('queued','running')
      AND EXISTS (SELECT 1 FROM background_job_waiters delivery
          JOIN background_job_waiters viewer ON viewer.job_id = delivery.consumer_ref
            AND viewer.target_node_id = delivery.target_node_id
          WHERE delivery.job_id = background_jobs.id
            AND delivery.consumer_kind = 'background_delivery'
            AND viewer.request_scope = 'playback-artifact'
            AND viewer.request_id = json_extract(NEW.request_json, '$.consumer_id'));
    DELETE FROM background_job_viewers_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_analysis_viewer_refresh
AFTER INSERT ON background_job_viewers_commands WHEN NEW.operation = 'refresh_analysis_viewers'
BEGIN
    UPDATE background_job_waiters SET
        deadline_ms = json_extract(NEW.request_json, '$.now_ms') + 120000,
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE request_scope IN ('playback-analysis','playback-artifact')
      AND state IN ('pending','awaiting_hydration')
      AND updated_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 30000
      AND deadline_ms > json_extract(NEW.request_json, '$.now_ms')
      AND (request_scope, request_id) IN (
          SELECT waiter.request_scope, waiter.request_id
          FROM background_job_waiters waiter
          JOIN media_sessions session ON session.user_id = json_extract(waiter.consumer_ref, '$.user_id')
            AND session.playback_id = json_extract(waiter.consumer_ref, '$.playback_id')
            AND json_extract(session.recipe_json, '$.request.file_id') = json_extract(waiter.consumer_ref, '$.file_id')
          JOIN media_playback_pointers pointer ON pointer.user_id = session.user_id
            AND pointer.playback_id = session.playback_id
            AND pointer.current_incarnation_id = session.incarnation_id
          WHERE waiter.request_scope IN ('playback-analysis','playback-artifact')
            AND waiter.state IN ('pending','awaiting_hydration')
            AND session.state = 'active'
            AND session.lease_expires_at_ms > json_extract(NEW.request_json, '$.now_ms')
          ORDER BY waiter.deadline_ms, waiter.request_id LIMIT 128);
    UPDATE background_jobs SET priority = 3
    WHERE kind = 'artifact_hydrate' AND state IN ('queued','running')
      AND EXISTS (SELECT 1 FROM background_job_waiters delivery
          JOIN background_job_waiters viewer ON viewer.job_id = delivery.consumer_ref
            AND viewer.target_node_id = delivery.target_node_id
          WHERE delivery.job_id = background_jobs.id
            AND delivery.consumer_kind = 'background_delivery'
            AND viewer.consumer_kind = 'playback_fragment'
            AND viewer.state IN ('pending','awaiting_hydration')
            AND viewer.deadline_ms > json_extract(NEW.request_json, '$.now_ms'));
    DELETE FROM background_job_viewers_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_publish_copy_output_command
AFTER INSERT ON background_job_copy_commands WHEN NEW.operation='publish_copy_output'
BEGIN
    UPDATE background_jobs SET state='succeeded', result_ref=json_extract(NEW.result_json,'$.result_ref'),
        owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL,
        revision=revision+1,updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE id=json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome')='published';
    UPDATE background_job_waiters SET state=CASE
        WHEN deadline_ms<=json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled'
        WHEN target_node_id IS NULL OR target_node_id=json_extract(NEW.request_json,'$.token.node_id') THEN 'succeeded'
        ELSE 'cancelled' END,
        result_ref=json_extract(NEW.result_json,'$.result_ref'),updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id=json_extract(NEW.result_json,'$.job_id') AND state='pending'
        AND json_extract(NEW.result_json,'$.outcome')='published';
    DELETE FROM background_job_copy_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_subtitle_managed_config_write AFTER INSERT ON background_job_subtitle_commands
WHEN NEW.operation='subtitle_managed_config'
BEGIN
 INSERT INTO settings(key,value,updated_at)
 SELECT 'subtitles.transcription.managed.v1',json(json_extract(NEW.request_json,'$.managed')),json_extract(NEW.request_json,'$.now_ms')/1000
 WHERE NEW.result_json='true'
 ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at;
 INSERT INTO settings(key,value,updated_at)
 SELECT 'subtitles.transcription.config',json(json_extract(NEW.request_json,'$.legacy')),json_extract(NEW.request_json,'$.now_ms')/1000
 WHERE NEW.result_json='true'
 ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at;
 INSERT INTO settings(key,value,updated_at)
 SELECT 'subtitles.transcription.next_run','0',json_extract(NEW.request_json,'$.now_ms')/1000
 WHERE NEW.result_json='true'
 ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at;
 DELETE FROM background_job_subtitle_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_source_refusal_cleanup
AFTER INSERT ON background_job_source_commands WHEN NEW.operation IN ('source_pause','source_resume') AND NEW.result_json='false'
BEGIN
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_playback_analysis_suspend_effects
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_suspend_interest' AND NEW.result_json='true'
BEGIN
    INSERT INTO playback_analysis_suspensions
    SELECT json_extract(NEW.request_json,'$.receipt_id'),waiter.request_id,request.request_id,request.requested_generation,
        json_extract(NEW.request_json,'$.user_id'),json_extract(NEW.request_json,'$.playback_id'),json_extract(NEW.request_json,'$.incarnation_id'),
        request.file_id,request.source_size,request.source_mtime,waiter.deadline_ms,waiter.deadline_ms,'suspended'
    FROM background_job_waiters waiter JOIN analysis_requests request
      ON request.request_id=json_extract(waiter.consumer_ref,'$.analysis_request_id')
      AND request.requested_generation=waiter.request_digest
    JOIN files file ON file.id=request.file_id AND file.size=request.source_size AND file.mtime=request.source_mtime
    WHERE waiter.request_scope='playback-analysis' AND (waiter.state IN ('pending','awaiting_hydration') OR (waiter.state='cancelled' AND EXISTS(SELECT 1 FROM playback_analysis_suspensions prior WHERE prior.consumer_id=waiter.request_id AND prior.phase='suspended' AND prior.expires_at_ms>json_extract(NEW.request_json,'$.now_ms'))))
      AND waiter.deadline_ms>json_extract(NEW.request_json,'$.now_ms') AND request.state IN ('queued','running','submitted')
      AND json_extract(waiter.consumer_ref,'$.user_id')=json_extract(NEW.request_json,'$.user_id')
      AND json_extract(waiter.consumer_ref,'$.playback_id')=json_extract(NEW.request_json,'$.playback_id')
      AND request.file_id=json_extract(NEW.request_json,'$.file_id')
      AND request.source_size=json_extract(NEW.request_json,'$.source_size') AND request.source_mtime=json_extract(NEW.request_json,'$.source_mtime');
    UPDATE background_job_waiters SET state='cancelled',updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE request_scope='playback-analysis' AND request_id IN
      (SELECT consumer_id FROM playback_analysis_suspensions WHERE receipt_id=json_extract(NEW.request_json,'$.receipt_id'));
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_playback_analysis_restore_effects
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_restore_interest' AND NEW.result_json='true'
BEGIN
    UPDATE playback_analysis_suspensions SET phase='restoring' WHERE receipt_id=json_extract(NEW.request_json,'$.receipt_id');
    UPDATE background_job_waiters SET state='pending',updated_at_ms=json_extract(NEW.request_json,'$.now_ms'),
      deadline_ms=MIN(json_extract(NEW.request_json,'$.now_ms')+120000,(SELECT prior_deadline_ms FROM playback_analysis_suspensions held
        WHERE held.receipt_id=json_extract(NEW.request_json,'$.receipt_id') AND held.consumer_id=background_job_waiters.request_id)),
      job_id=COALESCE((SELECT CASE WHEN request.state='submitted' THEN
        (SELECT job_id FROM background_job_waiters submitted WHERE submitted.request_scope='analysis' AND submitted.request_id=request.request_id)
        ELSE request.request_id END FROM analysis_requests request JOIN playback_analysis_suspensions held ON held.analysis_request_id=request.request_id
          AND held.requested_generation=request.requested_generation WHERE held.receipt_id=json_extract(NEW.request_json,'$.receipt_id')
          AND held.consumer_id=background_job_waiters.request_id),job_id),
      consumer_kind=CASE WHEN EXISTS(SELECT 1 FROM analysis_requests request JOIN playback_analysis_suspensions held
          ON held.analysis_request_id=request.request_id AND held.requested_generation=request.requested_generation
          WHERE held.receipt_id=json_extract(NEW.request_json,'$.receipt_id') AND held.consumer_id=background_job_waiters.request_id
          AND request.state='submitted') THEN 'playback_fragment' ELSE 'playback_analysis' END
    WHERE request_scope='playback-analysis' AND state='cancelled'
      AND NOT EXISTS(SELECT 1 FROM playback_analysis_suspensions other WHERE other.consumer_id=background_job_waiters.request_id
        AND other.phase='suspended' AND other.expires_at_ms>json_extract(NEW.request_json,'$.now_ms'))
      AND request_id IN (SELECT held.consumer_id FROM playback_analysis_suspensions held JOIN analysis_requests request
        ON request.request_id=held.analysis_request_id AND request.requested_generation=held.requested_generation
        JOIN files file ON file.id=held.file_id AND file.size=held.source_size AND file.mtime=held.source_mtime
        WHERE held.receipt_id=json_extract(NEW.request_json,'$.receipt_id') AND held.prior_deadline_ms>json_extract(NEW.request_json,'$.now_ms')
          AND request.state IN ('queued','running','submitted') AND request.cancel_requested=0
          AND (EXISTS(SELECT 1 FROM media_session_requests demand WHERE demand.user_id=held.user_id
              AND demand.playback_id=held.playback_id AND demand.incarnation_id=held.incarnation_id AND demand.state='starting'
              AND demand.claim_expires_at_ms>json_extract(NEW.request_json,'$.now_ms'))
            OR EXISTS(SELECT 1 FROM media_sessions session JOIN media_playback_pointers pointer
              ON pointer.user_id=session.user_id AND pointer.playback_id=session.playback_id AND pointer.current_incarnation_id=session.incarnation_id
              WHERE session.user_id=held.user_id AND session.playback_id=held.playback_id AND session.incarnation_id=held.incarnation_id
                AND session.state='active' AND session.lease_expires_at_ms>json_extract(NEW.request_json,'$.now_ms')
                AND json_extract(session.recipe_json,'$.request.file_id')=held.file_id)));
    UPDATE analysis_requests SET priority='foreground',trigger='playback',updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE force_rebuild=0 AND state IN ('queued','running') AND EXISTS(SELECT 1 FROM background_job_waiters waiter
      WHERE waiter.request_scope='playback-analysis' AND json_extract(waiter.consumer_ref,'$.analysis_request_id')=analysis_requests.request_id
        AND waiter.state='pending' AND waiter.deadline_ms>json_extract(NEW.request_json,'$.now_ms'));
    UPDATE background_jobs SET priority=COALESCE((SELECT MAX(priority) FROM background_job_waiters viewer
      WHERE viewer.job_id=background_jobs.id AND viewer.state IN ('pending','awaiting_hydration')
        AND (viewer.deadline_ms IS NULL OR viewer.deadline_ms>json_extract(NEW.request_json,'$.now_ms'))),0)
    WHERE kind='fragment_index_build' AND state IN ('queued','running') AND id IN
      (SELECT waiter.job_id FROM background_job_waiters waiter JOIN playback_analysis_suspensions held
        ON held.consumer_id=waiter.request_id WHERE held.receipt_id=json_extract(NEW.request_json,'$.receipt_id')
          AND waiter.request_scope='playback-analysis' AND waiter.state='pending');
    DELETE FROM playback_analysis_suspensions WHERE receipt_id=json_extract(NEW.request_json,'$.receipt_id');
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_playback_analysis_suspension_command_cleanup
AFTER INSERT ON background_job_source_commands WHEN NEW.operation IN ('source_suspend_interest','source_restore_interest') AND NEW.result_json='false'
BEGIN
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_source_service_effects
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_service' AND json_type(NEW.result_json)='object'
BEGIN
    DELETE FROM background_source_service_grants WHERE epoch_id<json_extract(NEW.request_json,'$.epoch_id');
    DELETE FROM background_source_service_epochs WHERE epoch_id<json_extract(NEW.request_json,'$.epoch_id');
    INSERT INTO background_source_service_grants(receipt_id,owner_key,epoch_id,expires_at_ms,allocated_bytes,grant_json)
    VALUES(json_extract(NEW.result_json,'$.receipt_id'),json_extract(NEW.request_json,'$.owner_key'),
      json_extract(NEW.request_json,'$.epoch_id'),json_extract(NEW.result_json,'$.expires_at_ms'),json_extract(NEW.request_json,'$.charge_bytes'),NEW.result_json)
    ON CONFLICT(owner_key,epoch_id) DO UPDATE SET expires_at_ms=excluded.expires_at_ms,
      allocated_bytes=allocated_bytes+excluded.allocated_bytes,grant_json=excluded.grant_json;
    INSERT INTO background_source_service_epochs(resource_key,epoch_id,allocated_bytes)
    SELECT resource.value,json_extract(NEW.request_json,'$.epoch_id'),json_extract(NEW.request_json,'$.charge_bytes')
    FROM json_each(NEW.result_json,'$.resource_keys') resource WHERE json_extract(NEW.request_json,'$.charge_bytes')>0
    ON CONFLICT(resource_key,epoch_id) DO UPDATE SET allocated_bytes=allocated_bytes+excluded.allocated_bytes;
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_source_service_refusal_cleanup
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_service' AND NEW.result_json='false'
BEGIN
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_scan_request_v2_admitted
AFTER INSERT ON background_library_requests
WHEN EXISTS (SELECT 1 FROM background_job_lifecycle_commands command WHERE command.operation = 'enqueue'
    AND json_extract(command.request_json, '$.request.scope') = 'library'
    AND json_extract(command.request_json, '$.request.request_id') = NEW.request_id
    AND json_type(command.request_json, '$.scan_request_v2') = 'object')
BEGIN
    INSERT INTO background_scan_request_v2
        (request_id, key_id, key_hash, request_key, expected_files_json, created_at_ms, updated_at_ms)
    SELECT NEW.request_id, json_extract(command.request_json, '$.scan_request_v2.key_id'),
        json_extract(command.request_json, '$.scan_request_v2.key_hash'),
        json_extract(command.request_json, '$.scan_request_v2.request_key'),
        json_extract(command.request_json, '$.scan_request_v2.expected_files'),
        json_extract(command.request_json, '$.now_ms'), json_extract(command.request_json, '$.now_ms')
    FROM background_job_lifecycle_commands command
    WHERE command.operation = 'enqueue'
        AND json_extract(command.request_json, '$.request.scope') = 'library'
        AND json_extract(command.request_json, '$.request.request_id') = NEW.request_id
    -- One enqueue command names one request; the order only makes LIMIT 1
    -- deterministic should that ever stop being true.
    ORDER BY command.id
    LIMIT 1;
END;
-- next statement
CREATE TRIGGER job_dispatch_copy_index_v3_publish_command
AFTER INSERT ON background_job_copy_commands WHEN NEW.operation='publish_copy_index_v3'
BEGIN
    INSERT INTO copy_index_v3_artifacts(blob_sha256,contract_key,catalog_namespace,file_id,source_sha256,contract_version,output_contract_sha256,init_contract_sha256,bytes,built_by_node_id,built_at_ms,producer_engine_sha256)
    SELECT json_extract(NEW.request_json,'$.artifact.blob_sha256'),json_extract(NEW.request_json,'$.artifact.contract_key'),
        json_extract(NEW.request_json,'$.artifact.catalog_namespace'),json_extract(NEW.request_json,'$.artifact.file_id'),
        json_extract(NEW.request_json,'$.artifact.source_sha256'),json_extract(NEW.request_json,'$.artifact.contract_version'),
        json_extract(NEW.request_json,'$.artifact.output_contract_sha256'),json_extract(NEW.request_json,'$.artifact.init_contract_sha256'),
        json_extract(NEW.request_json,'$.artifact.bytes'),json_extract(NEW.request_json,'$.artifact.built_by_node_id'),
        json_extract(NEW.request_json,'$.artifact.built_at_ms'),json_extract(NEW.request_json,'$.artifact.producer_engine_sha256')
    WHERE json_extract(NEW.result_json,'$.outcome')='published'
    ON CONFLICT(contract_key,blob_sha256) DO NOTHING;

    -- Only the candidate the publisher verified locally is a location; a
    -- retained healthy head's older blob is never claimed on its behalf.
    INSERT INTO copy_index_v3_locations(contract_key,blob_sha256,node_id,bytes,verified_at_ms,last_seen_at_ms)
    SELECT json_extract(NEW.request_json,'$.artifact.contract_key'),json_extract(NEW.request_json,'$.artifact.blob_sha256'),
        json_extract(NEW.request_json,'$.token.node_id'),json_extract(NEW.request_json,'$.artifact.bytes'),
        json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms')
    WHERE json_extract(NEW.result_json,'$.outcome')='published'
    ON CONFLICT(contract_key,blob_sha256,node_id) DO UPDATE SET bytes=excluded.bytes,
        verified_at_ms=excluded.verified_at_ms,last_seen_at_ms=excluded.last_seen_at_ms;

    -- A pending or quarantined head adopts the candidate at the next epoch. A
    -- healthy same-contract head keeps its first variant and epoch unchanged.
    UPDATE copy_index_v3_heads SET state='healthy',
        contract_key=json_extract(NEW.request_json,'$.artifact.contract_key'),
        blob_sha256=json_extract(NEW.request_json,'$.artifact.blob_sha256'),
        head_epoch=head_epoch+1,published_generation=desired_generation,
        publisher_job_id=json_extract(NEW.request_json,'$.token.job_id'),
        publisher_fence=json_extract(NEW.request_json,'$.token.fence'),
        analysis_request_id=json_extract(NEW.request_json,'$.claim.request_id'),
        analysis_fence=json_extract(NEW.request_json,'$.claim.fence'),
        updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE source_key=json_extract(NEW.request_json,'$.source_key')
        AND state IN ('pending','quarantined')
        AND head_epoch=json_extract(NEW.request_json,'$.expected_head_epoch')
        AND desired_generation=json_extract(NEW.request_json,'$.source.requested_generation')
        AND json_extract(NEW.result_json,'$.outcome')='published';

    -- The pointer the result_ref names is exactly the one now stored, or the
    -- whole publication rolls back.
    SELECT RAISE(ABORT,'copy index v3 head publication postcondition')
    WHERE json_extract(NEW.result_json,'$.outcome')='published' AND NOT EXISTS(
        SELECT 1 FROM copy_index_v3_heads head
        WHERE head.source_key=json_extract(NEW.request_json,'$.source_key') AND head.state='healthy'
          AND head.contract_key=json_extract(json_extract(NEW.result_json,'$.result_ref'),'$.head.contract_key')
          AND head.blob_sha256=json_extract(json_extract(NEW.result_json,'$.result_ref'),'$.head.blob_sha256')
          AND head.head_epoch=json_extract(json_extract(NEW.result_json,'$.result_ref'),'$.head.head_epoch')
          AND head.published_generation=json_extract(NEW.request_json,'$.source.requested_generation')
          AND EXISTS(SELECT 1 FROM copy_index_v3_artifacts artifact WHERE artifact.contract_key=head.contract_key
              AND artifact.blob_sha256=head.blob_sha256));

    UPDATE analysis_attempts SET phase='published',terminal_code=NULL,
        phase_updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE request_id=json_extract(NEW.request_json,'$.claim.request_id')
        AND claim_epoch=json_extract(NEW.request_json,'$.claim.fence')
        AND json_extract(NEW.result_json,'$.outcome')='published';
    UPDATE analysis_requests SET state='ready',owner_node_id=NULL,lease_expires_ms=NULL,
        result_cache_key=json_extract(NEW.request_json,'$.artifact.contract_key'),last_error_code=NULL,
        updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE request_id=json_extract(NEW.request_json,'$.claim.request_id')
        AND owner_node_id=json_extract(NEW.request_json,'$.claim.node_id')
        AND fence=json_extract(NEW.request_json,'$.claim.fence') AND state='running'
        AND json_extract(NEW.result_json,'$.outcome')='published';

    UPDATE background_jobs SET state='succeeded',result_ref=json_extract(NEW.result_json,'$.result_ref'),
        owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL,
        revision=revision+1,updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE id=json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome')='published';

    UPDATE background_job_waiters SET state=CASE
        WHEN deadline_ms<=json_extract(NEW.request_json,'$.now_ms') THEN 'cancelled'
        WHEN retry_deadline_ms>0 AND retry_deadline_ms<=json_extract(NEW.request_json,'$.now_ms') THEN 'failed'
        WHEN target_node_id IS NULL OR target_node_id=json_extract(NEW.request_json,'$.token.node_id') THEN 'succeeded'
        ELSE 'awaiting_hydration' END,
        last_error_code=CASE WHEN retry_deadline_ms>0 AND retry_deadline_ms<=json_extract(NEW.request_json,'$.now_ms')
            THEN 'index_retry_window_expired' ELSE last_error_code END,
        result_ref=json_extract(NEW.result_json,'$.result_ref'),updated_at_ms=json_extract(NEW.request_json,'$.now_ms')
    WHERE job_id=json_extract(NEW.result_json,'$.job_id') AND state='pending'
        AND json_extract(NEW.result_json,'$.outcome')='published';
    -- Reproject after waiter settlement, as the fragment publisher does.
    UPDATE background_jobs SET priority=priority
    WHERE id=json_extract(NEW.result_json,'$.job_id') AND json_extract(NEW.result_json,'$.outcome')='published';
    DELETE FROM background_job_copy_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_storage_domains_apply
AFTER INSERT ON background_job_resources_commands WHEN NEW.operation = 'storage_domains_apply'
BEGIN
    DELETE FROM background_storage_domains
    WHERE json_extract(NEW.result_json, '$.verdict') = 'applied';
    INSERT INTO background_storage_domains(library_id, root_path, domain_id)
    SELECT json_extract(wanted.value, '$.library_id'), json_extract(wanted.value, '$.root_path'),
        json_extract(wanted.value, '$.domain_id')
    FROM background_storage_domain_pending pending, json_each(pending.mappings_json) wanted
    WHERE json_extract(NEW.result_json, '$.verdict') = 'applied'
      AND EXISTS (SELECT 1 FROM libraries library,
            json_each(CASE WHEN json_valid(library.paths) THEN library.paths ELSE '[]' END) root
          WHERE library.id = json_extract(wanted.value, '$.library_id')
            AND root.value = json_extract(wanted.value, '$.root_path'));
    UPDATE background_storage_domain_pending
    SET state = json_extract(NEW.result_json, '$.verdict'),
        settled_at_ms = json_extract(NEW.request_json, '$.now_ms'),
        settled_reason = json_extract(NEW.result_json, '$.reason')
    WHERE state = 'pending' AND json_extract(NEW.result_json, '$.verdict') IN ('applied','superseded');
    DELETE FROM background_job_resources_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_dv_refit_publish_refused
AFTER INSERT ON background_job_dv_refit_commands WHEN NEW.operation = 'publish_dv_refit'
 AND json_extract(NEW.result_json, '$.outcome') IS NOT 'published'
BEGIN
 DELETE FROM background_job_dv_refit_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_dv_refit_rebind
AFTER INSERT ON background_job_dv_refit_commands WHEN NEW.operation = 'rebind_dv_refit'
BEGIN
 UPDATE background_dv_refit_titles SET probe_revision = json_extract(NEW.request_json, '$.probe_revision')
 WHERE file_id = json_extract(NEW.request_json, '$.file_id') AND superseded_at_ms IS NULL
  AND source_size = json_extract(NEW.request_json, '$.source_size')
  AND source_mtime = json_extract(NEW.request_json, '$.source_mtime')
  AND video_index = json_extract(NEW.request_json, '$.video_index')
  AND helper_identity = json_extract(NEW.request_json, '$.helper_identity')
  AND fit_version = json_extract(NEW.request_json, '$.fit_version')
  AND EXISTS (SELECT 1 FROM files f WHERE f.id = json_extract(NEW.request_json, '$.file_id')
   AND f.size = json_extract(NEW.request_json, '$.source_size')
   AND f.mtime = json_extract(NEW.request_json, '$.source_mtime'));
 UPDATE background_dv_refit_outcomes SET probe_revision = json_extract(NEW.request_json, '$.probe_revision')
 WHERE identity = json_extract(NEW.request_json, '$.identity')
  AND file_id = json_extract(NEW.request_json, '$.file_id')
  AND source_size = json_extract(NEW.request_json, '$.source_size')
  AND source_mtime = json_extract(NEW.request_json, '$.source_mtime')
  AND video_index = json_extract(NEW.request_json, '$.video_index');
 DELETE FROM background_job_dv_refit_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_dv_title_jobs_bind_authority
BEFORE INSERT ON background_job_dv_title_commands WHEN NEW.operation='bind_dv_title'
BEGIN
 -- Rotation deletes the old row, so validate authority before that delete.
 -- A draining legacy worker may repeat its existing binding or first bind
 -- an unowned row. It cannot replace an existing scanner.
 -- Legacy workers always bind before claiming and assume any visible
 -- aggregate belongs to that revision. Skip incompatible or stale work
 -- without abandoning the remainder of the old worker's discovery page.
 SELECT RAISE(IGNORE)
 WHERE json_extract(NEW.request_json,'$.generation') IS NULL
  AND EXISTS(SELECT 1 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
   WHERE d.revision=json_extract(NEW.result_json,'$.previous_revision')
    AND ((d.scanner_digest IS NOT NULL AND d.scanner_digest IS NOT json_extract(NEW.request_json,'$.scanner'))
     OR (d.aggregate_revision IS NOT d.revision
      AND json_type(f.probe_json,'$.plurx_dv_title_v1') IS NOT NULL)));
 SELECT RAISE(ABORT,'stale or conflicting title scanner generation')
 WHERE NOT EXISTS(SELECT 1 FROM dv_title_jobs_demand d
  WHERE d.revision=json_extract(NEW.result_json,'$.previous_revision')
   AND ((json_extract(NEW.request_json,'$.rescan')=1
     AND d.scanner_digest IS json_extract(NEW.request_json,'$.scanner')
     AND json_extract(NEW.request_json,'$.generation')>=d.scanner_generation)
    OR d.scanner_digest IS NULL
    OR json_extract(NEW.request_json,'$.generation')>d.scanner_generation
    OR (d.scanner_digest IS json_extract(NEW.request_json,'$.scanner')
     AND COALESCE(json_extract(NEW.request_json,'$.generation'),d.scanner_generation)=d.scanner_generation
     AND json_extract(NEW.result_json,'$.rotate')=0)));
END;
-- next statement
CREATE TRIGGER job_dispatch_source_lease_offline_renew AFTER INSERT ON background_job_source_commands
WHEN NEW.operation='source_service' AND json_type(NEW.result_json)='object'
  AND json_extract(NEW.request_json,'$.kind')='offline'
BEGIN
  INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,projection_json,started_at_ms,renewed_at_ms,expires_at_ms)
  SELECT json_extract(NEW.request_json,'$.owner_key'),'offline',
    json_extract(NEW.request_json,'$.package_id'),json_extract(NEW.request_json,'$.claim_generation'),
    json_extract(NEW.request_json,'$.node_id'),
    COALESCE(json_extract(NEW.request_json,'$.owner'),
      json_object('kind','offline','package_id',json_extract(NEW.request_json,'$.package_id'),
        'node_id',json_extract(NEW.request_json,'$.node_id'),
        'claim_generation',json_extract(NEW.request_json,'$.claim_generation'))),
    json_extract(NEW.result_json,'$.resource_keys'),'active',NULL,
    json_extract(NEW.request_json,'$.now_ms'),json_extract(NEW.request_json,'$.now_ms'),
    json_extract(NEW.request_json,'$.now_ms')+30000
  ON CONFLICT(lease_id) DO UPDATE SET
    work_id=excluded.work_id,fence=excluded.fence,node_id=excluded.node_id,
    owner_json=excluded.owner_json,resource_keys_json=excluded.resource_keys_json,
    phase='active',projection_json=NULL,renewed_at_ms=excluded.renewed_at_ms,
    expires_at_ms=MAX(source_leases.expires_at_ms,excluded.expires_at_ms)
  WHERE source_leases.owner_kind='offline';
END;
-- next statement
CREATE TRIGGER job_dispatch_background_source_pause_effects
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_pause' AND NEW.result_json='true'
BEGIN
    INSERT INTO background_source_pauses(job_id,fence,node_id,boot_id,claim_id,resource_keys_json,phase,paused_at_ms)
    SELECT job.id,job.fence,job.owner_node_id,job.owner_boot_id,job.claim_id,
        COALESCE((SELECT json_group_array(resource_key) FROM background_job_reservations held
            WHERE held.job_id=job.id AND held.fence=job.fence AND held.resource_key LIKE 'source_io%'), '[]'),
        'paused',json_extract(NEW.request_json,'$.now_ms')
    FROM background_jobs job WHERE job.id=json_extract(NEW.request_json,'$.token.job_id')
    ON CONFLICT(job_id) DO UPDATE SET phase='paused',paused_at_ms=excluded.paused_at_ms;
    UPDATE source_leases SET phase='paused',renewed_at_ms=json_extract(NEW.request_json,'$.now_ms')
      WHERE lease_id='job:'||json_extract(NEW.request_json,'$.token.job_id')||':'||json_extract(NEW.request_json,'$.token.fence');
    DELETE FROM background_job_reservations WHERE job_id=json_extract(NEW.request_json,'$.token.job_id')
        AND fence=json_extract(NEW.request_json,'$.token.fence') AND resource_key LIKE 'source_io%';
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_source_resume_effects
AFTER INSERT ON background_job_source_commands WHEN NEW.operation='source_resume' AND NEW.result_json='true'
BEGIN
    DELETE FROM background_job_reservations WHERE expires_at_ms<=json_extract(NEW.request_json,'$.now_ms');
    INSERT INTO background_job_reservations(resource_key,slot,job_id,fence,expires_at_ms)
    SELECT resource.resource_key,(SELECT COALESCE(MAX(held.slot),-1)+1 FROM background_job_reservations held
        WHERE held.resource_key=resource.resource_key),paused.job_id,paused.fence,job.lease_expires_ms
    FROM background_source_pauses paused JOIN background_jobs job ON job.id=paused.job_id
      JOIN background_job_required_resources resource ON resource.job_id=job.id AND resource.resource_key LIKE 'source_io%'
    WHERE paused.job_id=json_extract(NEW.request_json,'$.token.job_id') AND paused.phase='paused';
    UPDATE source_leases SET resource_keys_json=(SELECT json_group_array(resource_key) FROM
      (SELECT resource_key FROM background_job_required_resources WHERE job_id=source_leases.work_id AND resource_key LIKE 'source_io%' ORDER BY resource_key)),
      phase='active',renewed_at_ms=json_extract(NEW.request_json,'$.now_ms')
      WHERE lease_id='job:'||json_extract(NEW.request_json,'$.token.job_id')||':'||json_extract(NEW.request_json,'$.token.fence')
      AND EXISTS(SELECT 1 FROM background_source_pauses paused WHERE paused.job_id=source_leases.work_id AND paused.phase='paused');
    UPDATE background_source_pauses SET resource_keys_json=(SELECT json_group_array(resource_key) FROM
      (SELECT resource_key FROM background_job_required_resources WHERE job_id=background_source_pauses.job_id AND resource_key LIKE 'source_io%' ORDER BY resource_key)),phase='active'
        WHERE job_id=json_extract(NEW.request_json,'$.token.job_id') AND phase='paused';
    DELETE FROM background_job_source_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_enqueue_command
AFTER INSERT ON background_job_lifecycle_commands WHEN NEW.operation = 'enqueue'
BEGIN
    UPDATE job_leases SET
        revision = json_extract(NEW.request_json, '$.producer_replacement.revision'),
        expires_at_ms = json_extract(NEW.request_json, '$.producer_replacement.expires_at_unix_ms'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE resource = json_extract(NEW.request_json, '$.producer_lease.resource')
        AND json_extract(NEW.result_json, '$.outcome') != 'producer_fenced';

    DELETE FROM background_jobs WHERE json_extract(NEW.result_json, '$.outcome') = 'accepted'
        AND (SELECT COUNT(*) FROM background_jobs) >= 10000
        AND id IN (SELECT job.id FROM background_jobs job
        WHERE job.state IN ('succeeded','failed','cancelled')
          AND job.id != json_extract(NEW.result_json, '$.job_id')
          AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
            AND remaining.kind = 'fragment_index_build'
            AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
          AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
        ORDER BY job.updated_at_ms, job.id LIMIT 128);

    INSERT INTO background_jobs (
        id, kind, payload_version, payload_json, dedupe_key, priority,
        state, target_node_id, not_before_ms, created_at_ms, updated_at_ms, attempt_limit)
    SELECT json_extract(NEW.result_json, '$.job_id'),
        json_extract(NEW.request_json, '$.payload.kind'), 1,
        json_extract(NEW.request_json, '$.payload'),
        json_extract(NEW.request_json, '$.dedupe_key'),
        json_extract(NEW.request_json, '$.priority'), 'queued',
        json_extract(NEW.request_json, '$.payload.target_node_id'),
        json_extract(NEW.request_json, '$.not_before_ms'),
        json_extract(NEW.request_json, '$.now_ms'),
        json_extract(NEW.request_json, '$.now_ms'),
        COALESCE(json_extract(NEW.request_json, '$.attempt_limit'), 5)
    WHERE json_extract(NEW.result_json, '$.outcome') = 'accepted'
        AND NOT EXISTS (SELECT 1 FROM background_jobs
            WHERE id = json_extract(NEW.result_json, '$.job_id'));

    INSERT INTO background_job_waiters (
        request_scope, request_id, request_digest, job_id, consumer_kind,
        consumer_ref, priority, state, target_node_id, deadline_ms,
        receipt_expires_ms, retain_identity, created_at_ms, updated_at_ms,
        attempt_limit, not_before_ms, participation_fence)
    SELECT json_extract(NEW.request_json, '$.request.scope'),
        json_extract(NEW.request_json, '$.request.request_id'),
        json_extract(NEW.request_json, '$.request.request_digest'),
        json_extract(NEW.result_json, '$.job_id'),
        json_extract(NEW.request_json, '$.request.consumer_kind'),
        json_extract(NEW.request_json, '$.request.consumer_ref'),
        json_extract(NEW.request_json, '$.priority'), 'pending',
        json_extract(NEW.request_json, '$.request.target_node_id'),
        json_extract(NEW.request_json, '$.request.deadline_ms'),
        json_extract(NEW.result_json, '$.receipt_expires_ms'),
        COALESCE(json_extract(NEW.request_json, '$.request.retain_identity'), 0),
        json_extract(NEW.request_json, '$.now_ms'),
        json_extract(NEW.request_json, '$.now_ms'),
        COALESCE(json_extract(NEW.request_json, '$.attempt_limit'), 5),
        json_extract(NEW.request_json, '$.not_before_ms'),
        COALESCE((SELECT fence FROM background_jobs WHERE id = json_extract(NEW.result_json, '$.job_id')
            AND state = 'running' AND json_extract(NEW.request_json, '$.not_before_ms') <= json_extract(NEW.request_json, '$.now_ms')), 0)
    WHERE json_extract(NEW.result_json, '$.outcome') = 'accepted';

    UPDATE background_job_waiters SET priority = MAX(priority,
        json_extract(NEW.request_json, '$.priority'))
    WHERE request_scope = json_extract(NEW.request_json, '$.request.scope')
        AND request_id = json_extract(NEW.request_json, '$.request.request_id')
        AND state = 'pending'
        AND json_extract(NEW.result_json, '$.outcome') = 'existing';

    UPDATE background_jobs SET priority = MAX(priority,
        json_extract(NEW.request_json, '$.priority'))
    WHERE id = json_extract(NEW.result_json, '$.job_id')
        AND state IN ('queued','running')
        AND json_extract(NEW.result_json, '$.outcome') IN ('accepted','existing')
        AND EXISTS (SELECT 1 FROM background_job_waiters
            WHERE request_scope = json_extract(NEW.request_json, '$.request.scope')
            AND request_id = json_extract(NEW.request_json, '$.request.request_id') AND state = 'pending');

    UPDATE background_jobs SET
        not_before_ms = CASE WHEN state = 'queued' THEN COALESCE((SELECT MIN(not_before_ms)
            FROM background_job_waiters WHERE job_id = background_jobs.id AND state = 'pending'), not_before_ms) ELSE not_before_ms END,
        retry_deadline_ms = CASE WHEN EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = background_jobs.id AND state = 'pending' AND retry_deadline_ms = 0) THEN 0
            ELSE COALESCE((SELECT MAX(retry_deadline_ms) FROM background_job_waiters
                WHERE job_id = background_jobs.id AND state = 'pending'), retry_deadline_ms) END
    WHERE id = json_extract(NEW.result_json, '$.job_id') AND kind = 'fragment_index_build'
        AND state IN ('queued','running') AND json_extract(NEW.result_json, '$.outcome') IN ('accepted','existing');

    UPDATE analysis_requests SET state = 'submitted', owner_node_id = NULL, lease_expires_ms = NULL,
        result_cache_key = json_extract(NEW.request_json, '$.fragment_domain.cache_key'),
        expected_predecessor_generation = COALESCE((SELECT generation_cache_key FROM cluster_fragment_index_heads
            WHERE logical_cache_key = json_extract(NEW.request_json, '$.logical_key')), ''),
        last_error_code = NULL, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE request_id = json_extract(NEW.request_json, '$.analysis_request.request_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted';

    INSERT INTO background_fragment_targets (cache_key, target_node_id, job_id)
    SELECT json_extract(NEW.request_json, '$.fragment_domain.cache_key'),
        json_extract(NEW.request_json, '$.fragment_domain.target_node_id'), json_extract(NEW.result_json, '$.job_id')
    WHERE json_type(NEW.request_json, '$.fragment_domain') IS NOT NULL
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted'
    ON CONFLICT(cache_key, target_node_id) DO UPDATE SET job_id = excluded.job_id;

    INSERT INTO cluster_fragment_index_jobs (cache_key, file_id, source_size, source_mtime, source_sha256,
        pipeline_sha256, priority, trigger, target_node_id, state, owner_node_id, fence, lease_expires_ms,
        attempts, not_before_ms, created_at_ms, updated_at_ms)
    SELECT json_extract(NEW.request_json, '$.fragment_domain.cache_key'),
        json_extract(NEW.request_json, '$.fragment_domain.file_id'), json_extract(NEW.request_json, '$.fragment_domain.source_size'),
        json_extract(NEW.request_json, '$.fragment_domain.source_mtime'), json_extract(NEW.request_json, '$.fragment_domain.source_sha256'),
        json_extract(NEW.request_json, '$.fragment_domain.pipeline_sha256'), json_extract(NEW.request_json, '$.fragment_domain.priority'),
        json_extract(NEW.request_json, '$.fragment_domain.trigger'), json_extract(NEW.request_json, '$.fragment_domain.target_node_id'),
        job.state, job.owner_node_id, job.fence, job.lease_expires_ms,
        job.failed_attempts + CASE WHEN job.state = 'running' THEN 1 ELSE 0 END,
        job.not_before_ms, job.created_at_ms, job.updated_at_ms
    FROM background_jobs job WHERE job.id = json_extract(NEW.result_json, '$.job_id')
        AND json_type(NEW.request_json, '$.fragment_domain') IS NOT NULL
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted'
    ON CONFLICT(cache_key, target_node_id) DO UPDATE SET state = excluded.state,
        owner_node_id = excluded.owner_node_id, fence = excluded.fence, lease_expires_ms = excluded.lease_expires_ms,
        priority = excluded.priority, trigger = excluded.trigger, updated_at_ms = excluded.updated_at_ms,
        attempts = CASE WHEN cluster_fragment_index_jobs.state = 'ready'
            OR json_extract(NEW.request_json, '$.analysis_request.force_rebuild') = 1 THEN excluded.attempts ELSE cluster_fragment_index_jobs.attempts END,
        attempt_errors = CASE WHEN cluster_fragment_index_jobs.state = 'ready'
            OR json_extract(NEW.request_json, '$.analysis_request.force_rebuild') = 1 THEN '' ELSE cluster_fragment_index_jobs.attempt_errors END,
        index_retry_deadline_ms = CASE WHEN cluster_fragment_index_jobs.state = 'ready'
            OR json_extract(NEW.request_json, '$.analysis_request.force_rebuild') = 1 THEN 0 ELSE cluster_fragment_index_jobs.index_retry_deadline_ms END,
        index_diagnostic_json = CASE WHEN cluster_fragment_index_jobs.state = 'ready'
            OR json_extract(NEW.request_json, '$.analysis_request.force_rebuild') = 1 THEN '' ELSE cluster_fragment_index_jobs.index_diagnostic_json END;

    UPDATE background_fragment_targets SET job_id = json_extract(NEW.result_json, '$.job_id')
    WHERE json_type(NEW.request_json, '$.delivery_parent') IS NOT NULL
        AND cache_key = substr(json_extract(NEW.request_json, '$.payload.artifact_key'), 10)
        AND target_node_id = json_extract(NEW.request_json, '$.payload.target_node_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted';

    -- Only the sealed snapshot importer can supply legacy_key. Admission,
    -- preserved ledgers and mapping advance in this same transaction.
    UPDATE background_job_waiters SET
        failed_attempts = json_extract(NEW.request_json, '$.legacy_failures'),
        retry_deadline_ms = COALESCE(json_extract(NEW.request_json, '$.legacy_snapshot.index_retry_deadline_ms'), 0),
        attempt_errors = COALESCE(json_extract(NEW.request_json, '$.legacy_snapshot.attempt_errors'), '') ||
            CASE WHEN json_extract(NEW.request_json, '$.legacy_snapshot.state') = 'running'
                THEN CASE WHEN COALESCE(json_extract(NEW.request_json, '$.legacy_snapshot.attempt_errors'), '') = ''
                    THEN 'legacy_abandoned' ELSE ',legacy_abandoned' END ELSE '' END,
        last_error_code = CASE WHEN json_extract(NEW.request_json, '$.legacy_snapshot.state') = 'running'
            THEN 'legacy_abandoned' ELSE json_extract(NEW.request_json, '$.legacy_snapshot.last_error_code') END,
        index_diagnostic_json = COALESCE(json_extract(NEW.request_json, '$.legacy_snapshot.index_diagnostic_json'), '')
    WHERE request_scope = json_extract(NEW.request_json, '$.request.scope')
        AND request_id = json_extract(NEW.request_json, '$.request.request_id')
        AND json_type(NEW.request_json, '$.legacy_key') IS NOT NULL
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted';

    UPDATE background_job_waiters SET state = CASE
        WHEN failed_attempts >= attempt_limit THEN 'failed'
        WHEN retry_deadline_ms > 0 AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms') THEN 'failed'
        WHEN (SELECT state FROM background_jobs WHERE id = job_id) IN ('failed','cancelled')
            THEN (SELECT state FROM background_jobs WHERE id = job_id)
        WHEN (SELECT state FROM background_jobs WHERE id = job_id) = 'succeeded'
            THEN CASE WHEN target_node_id IS NULL OR EXISTS (SELECT 1 FROM cluster_fragment_index_locations location
                WHERE location.cache_key = json_extract(NEW.request_json, '$.payload.cache_key')
                    AND location.node_id = background_job_waiters.target_node_id) THEN 'succeeded' ELSE 'awaiting_hydration' END
        ELSE state END,
        last_error_code = CASE WHEN failed_attempts >= attempt_limit THEN 'attempt_limit'
            WHEN retry_deadline_ms > 0 AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms') THEN 'index_retry_window_expired'
            ELSE last_error_code END,
        result_ref = (SELECT result_ref FROM background_jobs WHERE id = job_id)
    WHERE request_scope = json_extract(NEW.request_json, '$.request.scope')
        AND request_id = json_extract(NEW.request_json, '$.request.request_id')
        AND json_type(NEW.request_json, '$.legacy_key') IS NOT NULL
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted';

    INSERT INTO background_fragment_targets (cache_key, target_node_id, job_id)
    SELECT json_extract(NEW.request_json, '$.payload.cache_key'),
        COALESCE(json_extract(NEW.request_json, '$.request.target_node_id'), ''), json_extract(NEW.result_json, '$.job_id')
    WHERE json_type(NEW.request_json, '$.legacy_key') IS NOT NULL
        AND json_extract(NEW.request_json, '$.payload.kind') = 'fragment_index_build'
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted'
    ON CONFLICT(cache_key, target_node_id) DO UPDATE SET job_id = excluded.job_id;

    UPDATE background_jobs SET
        failed_attempts = CASE WHEN kind = 'transcode_prepare' THEN json_extract(NEW.request_json, '$.legacy_failures') ELSE failed_attempts END,
        checkpoint_json = CASE WHEN kind = 'transcode_prepare' THEN json_object(
            'staging_node_id', json_extract(NEW.request_json, '$.legacy_snapshot.staging_node_id'),
            'legacy_job_id', json_extract(NEW.request_json, '$.legacy_snapshot.id'),
            'prefer_until_ms', json_extract(NEW.request_json, '$.now_ms') + 30000) ELSE checkpoint_json END,
        not_before_ms = COALESCE((SELECT MIN(not_before_ms) FROM background_job_waiters
            WHERE job_id = background_jobs.id AND state = 'pending'), not_before_ms),
        retry_deadline_ms = CASE WHEN EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = background_jobs.id AND state = 'pending' AND retry_deadline_ms = 0) THEN 0
            ELSE COALESCE((SELECT MAX(retry_deadline_ms) FROM background_job_waiters
                WHERE job_id = background_jobs.id AND state = 'pending'), retry_deadline_ms) END,
        state = CASE WHEN state = 'queued' AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = background_jobs.id AND state = 'pending')
            AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
                AND remaining.legacy_key != json_extract(NEW.request_json, '$.legacy_key')
                AND remaining.kind = 'fragment_index_build'
                AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(NEW.request_json, '$.payload.cache_key'))
            THEN 'failed' ELSE state END,
        created_at_ms = MIN(created_at_ms, json_extract(NEW.request_json, '$.legacy_snapshot.created_at_ms'))
    WHERE id = json_extract(NEW.result_json, '$.job_id') AND state IN ('queued','running')
        AND json_type(NEW.request_json, '$.legacy_key') IS NOT NULL
        AND json_extract(NEW.result_json, '$.outcome') = 'accepted';

    UPDATE background_job_legacy SET state = CASE WHEN json_extract(NEW.result_json, '$.outcome') IN ('accepted','existing')
        THEN 'materialized' ELSE 'failed' END,
        job_id = json_extract(NEW.result_json, '$.job_id'), outcome = json_extract(NEW.result_json, '$.outcome'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE legacy_key = json_extract(NEW.request_json, '$.legacy_key') AND state = 'awaiting_import'
        AND json_extract(NEW.result_json, '$.outcome') IN ('accepted','existing','source_changed','conflict');

    DELETE FROM background_job_lifecycle_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_maintenance_command
AFTER INSERT ON background_job_maintenance_commands WHEN NEW.operation = 'maintain'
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
        SELECT request_scope, request_id FROM background_job_waiters
        WHERE state IN ('pending','awaiting_hydration')
          AND deadline_ms <= json_extract(NEW.request_json, '$.now_ms')
        ORDER BY deadline_ms, request_scope, request_id LIMIT 128);
    UPDATE background_jobs SET priority = COALESCE((SELECT MAX(priority)
        FROM background_job_waiters WHERE job_id = background_jobs.id
          AND state IN ('pending','awaiting_hydration')
          AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json, '$.now_ms'))), 0)
    WHERE id IN (SELECT job_id FROM background_job_waiters
        WHERE state IN ('cancelled','failed') AND updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
        ORDER BY job_id LIMIT 128) AND state IN ('queued','running');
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
    WHERE id IN (SELECT job.id FROM background_jobs job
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
        SELECT old.job_id, old.fence FROM background_job_attempts old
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
        SELECT waiter.request_scope, waiter.request_id FROM background_job_waiters waiter
        WHERE waiter.state IN ('succeeded','failed','cancelled') AND waiter.retain_identity = 0
          AND waiter.request_scope NOT LIKE 'user:%'
          AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = waiter.job_id
            AND job.state IN ('queued','running','cancelling'))
        ORDER BY waiter.updated_at_ms, waiter.request_scope, waiter.request_id
        LIMIT CASE WHEN (SELECT COUNT(*) FROM background_job_waiters) >= 15360
                   THEN 128 ELSE 0 END);
    DELETE FROM background_jobs WHERE id IN (
        SELECT job.id FROM background_jobs job
        WHERE job.state IN ('succeeded','failed','cancelled')
          AND (job.updated_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000
            OR (SELECT COUNT(*) FROM background_jobs) >= 9000)
          AND NOT EXISTS (SELECT 1 FROM background_job_legacy remaining WHERE remaining.state = 'awaiting_import'
            AND remaining.kind = 'fragment_index_build'
            AND json_extract(remaining.snapshot_json, '$.cache_key') = json_extract(job.payload_json, '$.cache_key'))
          AND NOT EXISTS (SELECT 1 FROM background_job_waiters
            WHERE job_id = job.id AND state IN ('pending','awaiting_hydration'))
        ORDER BY job.updated_at_ms, job.id LIMIT 128);
    DELETE FROM background_job_maintenance_commands WHERE id = NEW.id;
END;
-- next statement
CREATE VIEW job_dispatch_service_scopes AS
WITH commands AS NOT MATERIALIZED (
 SELECT command.id,command.request_json,command.result_json,
   json_extract(command.request_json,'$.kind') AS kind,
   CASE json_extract(command.request_json,'$.kind') WHEN 'companion'
     THEN json_extract(command.request_json,'$.token.owner.owner_id')
     ELSE json_extract(command.request_json,'$.owner_key') END AS direct_lease,
   CASE json_extract(command.request_json,'$.kind')
     WHEN 'read_attestation' THEN json_extract(command.request_json,'$.file_id')
     WHEN 'companion' THEN json_extract(command.request_json,'$.token.owner.file_id')
     WHEN 'job' THEN json_extract(job.payload_json,'$.file_id')
     WHEN 'analysis' THEN analysis.file_id WHEN 'offline' THEN package.file_id END AS file_id,
   COALESCE(json_extract(job.payload_json,'$.library_id'),job_item.library_id) AS scope_library
 FROM background_job_source_commands command
 LEFT JOIN background_jobs job ON json_extract(command.request_json,'$.kind')='job'
   AND job.id=json_extract(command.request_json,'$.token.job_id')
 LEFT JOIN items job_item ON job_item.id=json_extract(job.payload_json,'$.item_id')
 LEFT JOIN analysis_requests analysis ON json_extract(command.request_json,'$.kind')='analysis'
   AND analysis.request_id=json_extract(command.request_json,'$.request_id')
 LEFT JOIN offline_packages package ON json_extract(command.request_json,'$.kind')='offline'
   AND package.id=json_extract(command.request_json,'$.package_id')
 WHERE command.operation='source_service' AND json_type(command.result_json)='object'
), scopes AS NOT MATERIALIZED (
 SELECT command.*,COALESCE(item.library_id,command.scope_library) AS library_id,file.path AS source_path
 FROM commands command LEFT JOIN files file ON file.id=command.file_id LEFT JOIN items item ON item.id=file.item_id
)
SELECT id,result_json,direct_lease AS lease_id,library_id,source_path FROM scopes
WHERE kind IN ('job','read_attestation','offline','companion') AND direct_lease IS NOT NULL
UNION ALL
SELECT scope.id,scope.result_json,held.lease_id,scope.library_id,scope.source_path
FROM scopes scope JOIN source_leases held ON held.owner_kind='analysis'
 AND held.work_id=json_extract(scope.request_json,'$.request_id') AND held.fence=json_extract(scope.request_json,'$.fence')
 AND (json_extract(scope.request_json,'$.custody_id') IS NULL OR held.lease_id=json_extract(scope.request_json,'$.custody_id'))
WHERE scope.kind='analysis';
-- next statement
CREATE TRIGGER job_dispatch_source_lease_service_root_admission BEFORE INSERT ON background_job_source_commands WHEN NEW.operation='source_service' AND NEW.result_json<>'false' BEGIN SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM (SELECT resource_key FROM background_job_required_resources WHERE json_extract(NEW.request_json,'$.kind')='job' AND job_id=json_extract(NEW.request_json,'$.token.job_id') AND resource_key LIKE 'source_io%' UNION SELECT resource_key FROM analysis_required_resources WHERE json_extract(NEW.request_json,'$.kind')='analysis' AND request_id=json_extract(NEW.request_json,'$.request_id') UNION SELECT resource_key FROM source_lease_file_resources WHERE json_extract(NEW.request_json,'$.kind')='read_attestation' AND file_id=json_extract(NEW.request_json,'$.file_id') UNION SELECT resource.resource_key FROM offline_packages package JOIN source_lease_file_resources resource ON resource.file_id=package.file_id WHERE json_extract(NEW.request_json,'$.kind')='offline' AND package.id=json_extract(NEW.request_json,'$.package_id') UNION SELECT resource.resource_key FROM source_lease_effective_resources resource JOIN source_leases owned ON owned.lease_id=resource.lease_id WHERE owned.phase!='paused' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND (owned.lease_id=json_extract(NEW.request_json,'$.owner_key') OR owned.lease_id=json_extract(NEW.request_json,'$.custody_id') OR (owned.owner_kind='analysis' AND json_extract(NEW.request_json,'$.kind')='analysis' AND owned.work_id=json_extract(NEW.request_json,'$.request_id') AND owned.fence=json_extract(NEW.request_json,'$.fence')) OR (owned.owner_kind='playback' AND json_extract(NEW.request_json,'$.kind')='companion' AND owned.lease_id=json_extract(NEW.request_json,'$.token.owner.owner_id'))))) OR EXISTS(SELECT 1 FROM (SELECT resource_key FROM background_job_required_resources WHERE json_extract(NEW.request_json,'$.kind')='job' AND job_id=json_extract(NEW.request_json,'$.token.job_id') AND resource_key LIKE 'source_io%' UNION SELECT resource_key FROM analysis_required_resources WHERE json_extract(NEW.request_json,'$.kind')='analysis' AND request_id=json_extract(NEW.request_json,'$.request_id') UNION SELECT resource_key FROM source_lease_file_resources WHERE json_extract(NEW.request_json,'$.kind')='read_attestation' AND file_id=json_extract(NEW.request_json,'$.file_id') UNION SELECT resource.resource_key FROM offline_packages package JOIN source_lease_file_resources resource ON resource.file_id=package.file_id WHERE json_extract(NEW.request_json,'$.kind')='offline' AND package.id=json_extract(NEW.request_json,'$.package_id') UNION SELECT resource.resource_key FROM source_lease_effective_resources resource JOIN source_leases owned ON owned.lease_id=resource.lease_id WHERE owned.phase!='paused' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND (owned.lease_id=json_extract(NEW.request_json,'$.owner_key') OR owned.lease_id=json_extract(NEW.request_json,'$.custody_id') OR (owned.owner_kind='analysis' AND json_extract(NEW.request_json,'$.kind')='analysis' AND owned.work_id=json_extract(NEW.request_json,'$.request_id') AND owned.fence=json_extract(NEW.request_json,'$.fence')) OR (owned.owner_kind='playback' AND json_extract(NEW.request_json,'$.kind')='companion' AND owned.lease_id=json_extract(NEW.request_json,'$.token.owner.owner_id')))) required WHERE EXISTS(SELECT 1 FROM source_lease_permissions fg WHERE (fg.resource_key=required.resource_key OR fg.resource_key='source_io' OR required.resource_key='source_io') AND ((fg.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND COALESCE(fg.permits_through_ms,0)<=json_extract(NEW.request_json,'$.now_ms')) OR (fg.expires_at_ms<=json_extract(NEW.request_json,'$.now_ms') AND fg.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND fg.source_quiescent=0)))) OR (NOT EXISTS(SELECT 1 FROM json_each(NEW.result_json,'$.resource_keys') WHERE value='source_io') AND EXISTS(SELECT resource_key FROM (SELECT resource_key FROM background_job_required_resources WHERE json_extract(NEW.request_json,'$.kind')='job' AND job_id=json_extract(NEW.request_json,'$.token.job_id') AND resource_key LIKE 'source_io%' UNION SELECT resource_key FROM analysis_required_resources WHERE json_extract(NEW.request_json,'$.kind')='analysis' AND request_id=json_extract(NEW.request_json,'$.request_id') UNION SELECT resource_key FROM source_lease_file_resources WHERE json_extract(NEW.request_json,'$.kind')='read_attestation' AND file_id=json_extract(NEW.request_json,'$.file_id') UNION SELECT resource.resource_key FROM offline_packages package JOIN source_lease_file_resources resource ON resource.file_id=package.file_id WHERE json_extract(NEW.request_json,'$.kind')='offline' AND package.id=json_extract(NEW.request_json,'$.package_id') UNION SELECT resource.resource_key FROM source_lease_effective_resources resource JOIN source_leases owned ON owned.lease_id=resource.lease_id WHERE owned.phase!='paused' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND (owned.lease_id=json_extract(NEW.request_json,'$.owner_key') OR owned.lease_id=json_extract(NEW.request_json,'$.custody_id') OR (owned.owner_kind='analysis' AND json_extract(NEW.request_json,'$.kind')='analysis' AND owned.work_id=json_extract(NEW.request_json,'$.request_id') AND owned.fence=json_extract(NEW.request_json,'$.fence')) OR (owned.owner_kind='playback' AND json_extract(NEW.request_json,'$.kind')='companion' AND owned.lease_id=json_extract(NEW.request_json,'$.token.owner.owner_id')))) EXCEPT SELECT value FROM json_each(NEW.result_json,'$.resource_keys'))) THEN RAISE(IGNORE) END; END;
-- next statement
CREATE TRIGGER job_dispatch_dv_m7_title_outcomes_v1_publish
AFTER INSERT ON background_job_dv_title_commands
WHEN NEW.operation='publish_dv_title' AND json_extract(NEW.result_json,'$.outcome')='published'
 AND json_extract(NEW.result_json,'$.job_id') IS NOT NULL
 AND json_type(NEW.request_json,'$.m7')='object'
BEGIN
 INSERT INTO dv_m7_title_outcomes_v1(revision,file_id,identity,fit_table,outcome,gate,at_ms)
 SELECT d.revision,d.file_id,json_extract(NEW.request_json,'$.m7.identity'),
  COALESCE((SELECT t.curve_digest FROM background_dv_refit_titles t
   WHERE t.file_id=f.id AND t.superseded_at_ms IS NULL AND t.verdict='fitted'
    AND t.fit_version=json_extract(NEW.request_json,'$.m7.fit_version')
    AND t.source_size=f.size AND t.source_mtime=f.mtime),''),
  json_extract(NEW.request_json,'$.m7.outcome'),json_extract(NEW.request_json,'$.m7.gate'),
  json_extract(NEW.request_json,'$.now_ms')
 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
 WHERE d.revision=json_extract(NEW.request_json,'$.output.probe_revision')
  AND d.file_id=json_extract(NEW.request_json,'$.output.file_id')
 ON CONFLICT(revision) DO UPDATE SET file_id=excluded.file_id,identity=excluded.identity,
  fit_table=excluded.fit_table,outcome=excluded.outcome,gate=excluded.gate,at_ms=excluded.at_ms;
END;
-- next statement
CREATE TRIGGER job_dispatch_source_lease_resume_admission BEFORE INSERT ON background_job_source_commands WHEN NEW.operation='source_resume' AND NEW.result_json='true' BEGIN SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM background_jobs job JOIN background_source_pauses paused ON paused.job_id=job.id AND paused.fence=job.fence AND paused.node_id=job.owner_node_id AND paused.boot_id=job.owner_boot_id AND paused.claim_id=job.claim_id WHERE job.id=json_extract(NEW.request_json,'$.token.job_id') AND job.fence=json_extract(NEW.request_json,'$.token.fence') AND job.owner_node_id=json_extract(NEW.request_json,'$.token.node_id') AND job.owner_boot_id=json_extract(NEW.request_json,'$.token.boot_id') AND job.claim_id=json_extract(NEW.request_json,'$.token.claim_id') AND job.state='running' AND job.lease_expires_ms>json_extract(NEW.request_json,'$.now_ms') AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id) AND ((paused.phase='active' AND EXISTS(SELECT 1 FROM source_leases owned WHERE owned.lease_id='job:'||job.id||':'||job.fence AND owned.owner_kind='job' AND owned.node_id=job.owner_node_id AND owned.phase='active' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000)) OR (paused.phase='paused' AND EXISTS(SELECT 1 FROM background_job_required_resources required WHERE required.job_id=job.id AND required.resource_key LIKE 'source_io%') AND NOT EXISTS(SELECT 1 FROM background_job_required_resources required WHERE required.job_id=job.id AND required.resource_key LIKE 'source_io%' AND (EXISTS(SELECT 1 FROM source_lease_permissions fg WHERE (fg.resource_key=required.resource_key OR fg.resource_key='source_io' OR required.resource_key='source_io') AND ((fg.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND COALESCE(fg.permits_through_ms,0)<=json_extract(NEW.request_json,'$.now_ms')) OR (fg.expires_at_ms<=json_extract(NEW.request_json,'$.now_ms') AND fg.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND fg.source_quiescent=0))) OR EXISTS(SELECT 1 FROM source_leases prep JOIN source_lease_effective_resources prep_key ON prep_key.lease_id=prep.lease_id WHERE prep.owner_kind='lease' AND prep.phase!='paused' AND prep.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND (prep_key.resource_key=required.resource_key OR prep_key.resource_key='source_io' OR required.resource_key='source_io')) OR ((required.resource_key='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE held.node_id=job.owner_node_id AND (held.owner_kind!='playback' AND held.phase!='paused' AND held.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000))>=(SELECT readers FROM source_lease_limits WHERE resource_key=required.resource_key)+1) OR (required.resource_key!='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE EXISTS(SELECT 1 FROM source_lease_effective_resources held_key WHERE held_key.lease_id=held.lease_id AND (held_key.resource_key=required.resource_key OR (substr(required.resource_key,1,15)='source_io:root/' AND NOT EXISTS(SELECT 1 FROM source_lease_effective_resources rooted WHERE rooted.lease_id=held.lease_id AND substr(rooted.resource_key,1,15)='source_io:root/') AND (held_key.resource_key='source_io' OR held_key.resource_key IN(SELECT resource_key FROM source_lease_root_resources WHERE root_key=required.resource_key))))) AND (held.owner_kind!='playback' AND held.phase!='paused' AND held.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000))>=(SELECT readers FROM source_lease_limits WHERE resource_key=required.resource_key)+1)) OR (NOT EXISTS (SELECT 1 FROM background_job_waiters interest
          WHERE interest.job_id = job.id
            AND interest.state IN ('pending','awaiting_hydration')
            AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract(NEW.request_json,'$.now_ms'))
            AND (interest.consumer_kind IN ('playback_fragment','playback_qualification')
              OR (interest.consumer_kind = 'background_delivery' AND EXISTS (
                  SELECT 1 FROM background_job_waiters viewer
                  WHERE viewer.job_id = interest.consumer_ref
                    AND viewer.target_node_id = interest.target_node_id
                    AND viewer.consumer_kind = 'playback_fragment'
                    AND viewer.state IN ('pending','awaiting_hydration')
                    AND viewer.deadline_ms > json_extract(NEW.request_json,'$.now_ms')))
              OR (interest.consumer_kind IN ('subtitle_translation','subtitle_translation_range') AND EXISTS (
                  SELECT 1 FROM background_jobs live_range WHERE live_range.id=interest.job_id
                    AND ((interest.consumer_kind='subtitle_translation_range' AND live_range.kind='subtitle_translation_range')
                      OR (interest.consumer_kind='subtitle_translation' AND live_range.kind='subtitle_translation_prepare')) AND (EXISTS (SELECT 1 FROM subtitle_translation_operations op JOIN files f ON f.id=op.file_id
      JOIN settings config ON config.key='subtitles.ai.v1'
      WHERE op.id=COALESCE(json_extract(live_range.payload_json,'$.operation_id'),json_extract(live_range.payload_json,'$.recipe.operation_id'))
      AND op.operation_epoch=COALESCE(json_extract(live_range.payload_json,'$.operation_epoch'),json_extract(live_range.payload_json,'$.recipe.operation_epoch'))
      AND op.stopped=0 AND op.state NOT IN ('failed','stopped','complete')
      AND op.target_node_id=json_extract(live_range.payload_json,'$.target_node_id')
      AND ((json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' AND op.preparation_job_id=live_range.id)
        OR (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_range'
          AND op.preparation_job_id=json_extract(live_range.payload_json,'$.producer_preparation_job_id')))
      AND f.id=json_extract(live_range.payload_json,'$.file_id') AND f.probe_json IS NOT NULL
      AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
      AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
        AND json_type(config.value,'$.from_audio')='true' ELSE 0 END
      AND EXISTS (SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
        WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
        AND d.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
        AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        json_extract(live_range.payload_json,'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)
        AND CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
        OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities continuity
          WHERE continuity.job_id=live_range.id AND continuity.fence=job.fence
          AND continuity.demand_id=d.id AND continuity.continuity_id=d.continuity_id)))
      AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        (op.asset_id=json_extract(live_range.payload_json,'$.recipe.asset_id') AND EXISTS (
          SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.retired_at_ms IS NULL
          AND a.source_json=op.source_json AND a.profile_json=op.profile_json)))))))
              OR (interest.consumer_kind = 'subtitle_source' AND EXISTS (
                  SELECT 1 FROM analysis_requests request
                  WHERE request.request_id = interest.consumer_ref
                    AND request.component = 'subtitle_source'
                    AND request.trigger = 'playback'
                    AND request.state IN ('queued','running'))))) AND ((required.resource_key='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE held.node_id=job.owner_node_id AND (held.owner_kind!='playback' AND held.phase!='paused' AND held.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000) AND NOT ((held.owner_kind='job' AND EXISTS (SELECT 1 FROM background_job_waiters interest
          WHERE interest.job_id = held.work_id
            AND interest.state IN ('pending','awaiting_hydration')
            AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract(NEW.request_json,'$.now_ms'))
            AND (interest.consumer_kind IN ('playback_fragment','playback_qualification')
              OR (interest.consumer_kind = 'background_delivery' AND EXISTS (
                  SELECT 1 FROM background_job_waiters viewer
                  WHERE viewer.job_id = interest.consumer_ref
                    AND viewer.target_node_id = interest.target_node_id
                    AND viewer.consumer_kind = 'playback_fragment'
                    AND viewer.state IN ('pending','awaiting_hydration')
                    AND viewer.deadline_ms > json_extract(NEW.request_json,'$.now_ms')))
              OR (interest.consumer_kind IN ('subtitle_translation','subtitle_translation_range') AND EXISTS (
                  SELECT 1 FROM background_jobs live_range WHERE live_range.id=interest.job_id
                    AND ((interest.consumer_kind='subtitle_translation_range' AND live_range.kind='subtitle_translation_range')
                      OR (interest.consumer_kind='subtitle_translation' AND live_range.kind='subtitle_translation_prepare')) AND (EXISTS (SELECT 1 FROM subtitle_translation_operations op JOIN files f ON f.id=op.file_id
      JOIN settings config ON config.key='subtitles.ai.v1'
      WHERE op.id=COALESCE(json_extract(live_range.payload_json,'$.operation_id'),json_extract(live_range.payload_json,'$.recipe.operation_id'))
      AND op.operation_epoch=COALESCE(json_extract(live_range.payload_json,'$.operation_epoch'),json_extract(live_range.payload_json,'$.recipe.operation_epoch'))
      AND op.stopped=0 AND op.state NOT IN ('failed','stopped','complete')
      AND op.target_node_id=json_extract(live_range.payload_json,'$.target_node_id')
      AND ((json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' AND op.preparation_job_id=live_range.id)
        OR (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_range'
          AND op.preparation_job_id=json_extract(live_range.payload_json,'$.producer_preparation_job_id')))
      AND f.id=json_extract(live_range.payload_json,'$.file_id') AND f.probe_json IS NOT NULL
      AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
      AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
        AND json_type(config.value,'$.from_audio')='true' ELSE 0 END
      AND EXISTS (SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
        WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
        AND d.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
        AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        json_extract(live_range.payload_json,'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)
        AND CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
        OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities continuity
          WHERE continuity.job_id=live_range.id AND continuity.fence=live_range.fence
          AND continuity.demand_id=d.id AND continuity.continuity_id=d.continuity_id)))
      AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        (op.asset_id=json_extract(live_range.payload_json,'$.recipe.asset_id') AND EXISTS (
          SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.retired_at_ms IS NULL
          AND a.source_json=op.source_json AND a.profile_json=op.profile_json)))))))
              OR (interest.consumer_kind = 'subtitle_source' AND EXISTS (
                  SELECT 1 FROM analysis_requests request
                  WHERE request.request_id = interest.consumer_ref
                    AND request.component = 'subtitle_source'
                    AND request.trigger = 'playback'
                    AND request.state IN ('queued','running')))))) OR (held.owner_kind='analysis' AND EXISTS (SELECT 1 FROM background_job_waiters viewer WHERE viewer.request_scope='playback-analysis' AND viewer.job_id=held.work_id AND viewer.state='pending' AND viewer.deadline_ms>json_extract(NEW.request_json,'$.now_ms')))))>=(SELECT readers FROM source_lease_limits WHERE resource_key=required.resource_key)) OR (required.resource_key!='source_io' AND (SELECT COUNT(*) FROM source_leases held WHERE EXISTS(SELECT 1 FROM source_lease_effective_resources held_key WHERE held_key.lease_id=held.lease_id AND (held_key.resource_key=required.resource_key OR (substr(required.resource_key,1,15)='source_io:root/' AND NOT EXISTS(SELECT 1 FROM source_lease_effective_resources rooted WHERE rooted.lease_id=held.lease_id AND substr(rooted.resource_key,1,15)='source_io:root/') AND (held_key.resource_key='source_io' OR held_key.resource_key IN(SELECT resource_key FROM source_lease_root_resources WHERE root_key=required.resource_key))))) AND (held.owner_kind!='playback' AND held.phase!='paused' AND held.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000) AND NOT ((held.owner_kind='job' AND EXISTS (SELECT 1 FROM background_job_waiters interest
          WHERE interest.job_id = held.work_id
            AND interest.state IN ('pending','awaiting_hydration')
            AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract(NEW.request_json,'$.now_ms'))
            AND (interest.consumer_kind IN ('playback_fragment','playback_qualification')
              OR (interest.consumer_kind = 'background_delivery' AND EXISTS (
                  SELECT 1 FROM background_job_waiters viewer
                  WHERE viewer.job_id = interest.consumer_ref
                    AND viewer.target_node_id = interest.target_node_id
                    AND viewer.consumer_kind = 'playback_fragment'
                    AND viewer.state IN ('pending','awaiting_hydration')
                    AND viewer.deadline_ms > json_extract(NEW.request_json,'$.now_ms')))
              OR (interest.consumer_kind IN ('subtitle_translation','subtitle_translation_range') AND EXISTS (
                  SELECT 1 FROM background_jobs live_range WHERE live_range.id=interest.job_id
                    AND ((interest.consumer_kind='subtitle_translation_range' AND live_range.kind='subtitle_translation_range')
                      OR (interest.consumer_kind='subtitle_translation' AND live_range.kind='subtitle_translation_prepare')) AND (EXISTS (SELECT 1 FROM subtitle_translation_operations op JOIN files f ON f.id=op.file_id
      JOIN settings config ON config.key='subtitles.ai.v1'
      WHERE op.id=COALESCE(json_extract(live_range.payload_json,'$.operation_id'),json_extract(live_range.payload_json,'$.recipe.operation_id'))
      AND op.operation_epoch=COALESCE(json_extract(live_range.payload_json,'$.operation_epoch'),json_extract(live_range.payload_json,'$.recipe.operation_epoch'))
      AND op.stopped=0 AND op.state NOT IN ('failed','stopped','complete')
      AND op.target_node_id=json_extract(live_range.payload_json,'$.target_node_id')
      AND ((json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' AND op.preparation_job_id=live_range.id)
        OR (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_range'
          AND op.preparation_job_id=json_extract(live_range.payload_json,'$.producer_preparation_job_id')))
      AND f.id=json_extract(live_range.payload_json,'$.file_id') AND f.probe_json IS NOT NULL
      AND f.size=json_extract(op.source_json,'$.source_size') AND f.mtime=json_extract(op.source_json,'$.source_mtime')
      AND CASE WHEN json_valid(config.value) THEN json_extract(config.value,'$.version')=1
        AND json_type(config.value,'$.from_audio')='true' ELSE 0 END
      AND EXISTS (SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
        WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
        AND d.expires_at_ms>json_extract(NEW.request_json,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
        AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        json_extract(live_range.payload_json,'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)
        AND CAST(d.position_ms/json_extract(op.profile_json,'$.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
        OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities continuity
          WHERE continuity.job_id=live_range.id AND continuity.fence=live_range.fence
          AND continuity.demand_id=d.id AND continuity.continuity_id=d.continuity_id)))
      AND (json_extract(live_range.payload_json,'$.kind')='subtitle_translation_prepare' OR
        (op.asset_id=json_extract(live_range.payload_json,'$.recipe.asset_id') AND EXISTS (
          SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.retired_at_ms IS NULL
          AND a.source_json=op.source_json AND a.profile_json=op.profile_json)))))))
              OR (interest.consumer_kind = 'subtitle_source' AND EXISTS (
                  SELECT 1 FROM analysis_requests request
                  WHERE request.request_id = interest.consumer_ref
                    AND request.component = 'subtitle_source'
                    AND request.trigger = 'playback'
                    AND request.state IN ('queued','running')))))) OR (held.owner_kind='analysis' AND EXISTS (SELECT 1 FROM background_job_waiters viewer WHERE viewer.request_scope='playback-analysis' AND viewer.job_id=held.work_id AND viewer.state='pending' AND viewer.deadline_ms>json_extract(NEW.request_json,'$.now_ms')))))>=(SELECT readers FROM source_lease_limits WHERE resource_key=required.resource_key))))))))) THEN RAISE(IGNORE) END; END;
-- next statement
CREATE TRIGGER job_dispatch_dv_title_jobs_bind
AFTER INSERT ON background_job_dv_title_commands WHEN NEW.operation='bind_dv_title'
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
 DELETE FROM background_job_dv_title_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_dv_title_jobs_publish
AFTER INSERT ON background_job_dv_title_commands WHEN NEW.operation='publish_dv_title'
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
 DELETE FROM background_job_dv_title_commands WHERE id=NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_dv_refit_publish
AFTER INSERT ON background_job_dv_refit_commands WHEN NEW.operation = 'publish_dv_refit'
 AND json_extract(NEW.result_json, '$.outcome') = 'published'
BEGIN
 UPDATE background_dv_refit_titles SET superseded_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE file_id = json_extract(NEW.request_json, '$.title.file_id') AND superseded_at_ms IS NULL
  AND curve_digest IS NOT json_extract(NEW.request_json, '$.title.curve_digest');
 DELETE FROM background_dv_refit_scenes WHERE file_id = json_extract(NEW.request_json, '$.title.file_id')
  AND curve_digest = json_extract(NEW.request_json, '$.title.curve_digest');
 DELETE FROM background_dv_refit_titles WHERE file_id = json_extract(NEW.request_json, '$.title.file_id')
  AND curve_digest = json_extract(NEW.request_json, '$.title.curve_digest');
 INSERT INTO background_dv_refit_titles(file_id, curve_digest, job_id, source_size, source_mtime,
  video_index, probe_revision, helper_identity, fit_version, verdict, reason, gain, scene_count, frames,
  created_at_ms, superseded_at_ms)
 SELECT json_extract(NEW.request_json, '$.title.file_id'), json_extract(NEW.request_json, '$.title.curve_digest'),
  json_extract(NEW.request_json, '$.token.job_id'),
  json_extract(NEW.request_json, '$.title.source_size'), json_extract(NEW.request_json, '$.title.source_mtime'),
  json_extract(NEW.request_json, '$.title.video_index'), json_extract(NEW.request_json, '$.title.probe_revision'),
  json_extract(NEW.request_json, '$.title.helper_identity'), json_extract(NEW.request_json, '$.title.fit_version'),
  json_extract(NEW.request_json, '$.title.verdict'), json_extract(NEW.request_json, '$.title.reason'),
  json_extract(NEW.request_json, '$.title.gain'), json_extract(NEW.request_json, '$.title.scene_count'),
  json_extract(NEW.request_json, '$.title.frames'), json_extract(NEW.request_json, '$.now_ms'), NULL;
 INSERT INTO background_dv_refit_scenes(file_id, curve_digest, scene_index, first_frame, frames, first_pts,
  end_pts, time_base, coefficients, reason, identity_error, fitted_error, gain)
 SELECT json_extract(NEW.request_json, '$.title.file_id'), json_extract(NEW.request_json, '$.title.curve_digest'),
  CAST(scene.key AS INTEGER), json_extract(scene.value, '$.first_frame'), json_extract(scene.value, '$.frames'),
  json_extract(scene.value, '$.first_pts'), json_extract(scene.value, '$.end_pts'),
  json_extract(scene.value, '$.time_base'),
  CASE WHEN json_type(scene.value, '$.coefficients') = 'object' THEN json_extract(scene.value, '$.coefficients') END,
  json_extract(scene.value, '$.reason'), json_extract(scene.value, '$.identity_error'),
  json_extract(scene.value, '$.fitted_error'), json_extract(scene.value, '$.gain')
 FROM json_each(NEW.request_json, '$.scenes') scene;
 DELETE FROM background_dv_refit_scenes WHERE rowid IN (SELECT scene.rowid
  FROM background_dv_refit_titles t CROSS JOIN background_dv_refit_scenes scene
   INDEXED BY sqlite_autoindex_background_dv_refit_scenes_1
  WHERE scene.file_id = t.file_id AND scene.curve_digest = t.curve_digest
   AND t.superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000);
 DELETE FROM background_dv_refit_titles
 WHERE superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000;
 UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
  owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
  revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE id = json_extract(NEW.result_json, '$.job_id');
 UPDATE background_job_waiters SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
  updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
 WHERE job_id = json_extract(NEW.result_json, '$.job_id') AND state = 'pending';
 DELETE FROM background_job_dv_refit_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_background_dv_refit_prune
AFTER INSERT ON background_job_dv_refit_commands WHEN NEW.operation = 'prune_dv_refit'
BEGIN
 DELETE FROM background_dv_refit_scenes WHERE rowid IN (SELECT scene.rowid
  FROM background_dv_refit_titles t CROSS JOIN background_dv_refit_scenes scene
   INDEXED BY sqlite_autoindex_background_dv_refit_scenes_1
  WHERE scene.file_id = t.file_id AND scene.curve_digest = t.curve_digest
   AND t.superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000);
 DELETE FROM background_dv_refit_titles
 WHERE superseded_at_ms <= json_extract(NEW.request_json, '$.now_ms') - 604800000;
 DELETE FROM background_dv_refit_outcomes WHERE NOT EXISTS (SELECT 1 FROM files f
  WHERE f.id = background_dv_refit_outcomes.file_id AND f.size = background_dv_refit_outcomes.source_size
   AND f.mtime = background_dv_refit_outcomes.source_mtime);
 DELETE FROM background_job_dv_refit_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_adaptive_source_scope_legacy_apply
BEFORE INSERT ON background_job_resources_commands
WHEN NEW.operation = 'storage_domains_apply'
    AND json_extract(NEW.result_json, '$.verdict') = 'applied'
    AND EXISTS (SELECT 1 FROM adaptive_source_scope_mapping_blockers)
BEGIN
    SELECT RAISE(ABORT, 'adaptive source storage-domain transition blocked');
END;
-- next statement
CREATE TRIGGER job_dispatch_encoded_output_publications_record
AFTER INSERT ON background_job_copy_commands
WHEN NEW.operation='publish_copy_output'
    AND json_extract(NEW.result_json,'$.outcome') IN ('published','already_published')
    AND EXISTS(SELECT 1 FROM background_jobs job
        WHERE job.id=json_extract(NEW.result_json,'$.job_id') AND job.kind='encoded_output_prepare')
BEGIN
    INSERT OR IGNORE INTO encoded_output_publications(claim_id,job_id,request_json,result_json)
    VALUES(NEW.id,json_extract(NEW.result_json,'$.job_id'),NEW.request_json,NEW.result_json);
END;
-- next statement
CREATE TRIGGER job_dispatch_background_job_publish_fragment_command
AFTER INSERT ON background_job_fragment_commands WHEN NEW.operation = 'publish_fragment'
BEGIN
    INSERT INTO cluster_fragment_index_artifacts (cache_key, file_id, source_size, source_mtime,
        source_sha256, pipeline_sha256, blob_sha256, bytes, built_by_node_id, built_at_ms)
    SELECT json_extract(NEW.request_json, '$.artifact.cache_key'),
        json_extract(NEW.request_json, '$.artifact.file_id'), json_extract(NEW.request_json, '$.artifact.source_size'),
        json_extract(NEW.request_json, '$.artifact.source_mtime'), json_extract(NEW.request_json, '$.artifact.source_sha256'),
        json_extract(NEW.request_json, '$.artifact.pipeline_sha256'), json_extract(NEW.request_json, '$.artifact.blob_sha256'),
        json_extract(NEW.request_json, '$.artifact.bytes'), json_extract(NEW.request_json, '$.artifact.built_by_node_id'),
        json_extract(NEW.request_json, '$.artifact.built_at_ms')
    WHERE json_extract(NEW.result_json, '$.outcome') = 'published'
    ON CONFLICT(cache_key) DO NOTHING;

    INSERT INTO cluster_fragment_index_locations (cache_key, node_id, bytes, verified_at_ms, last_seen_at_ms)
    SELECT json_extract(NEW.request_json, '$.artifact.cache_key'), json_extract(NEW.request_json, '$.token.node_id'),
        json_extract(NEW.request_json, '$.artifact.bytes'), json_extract(NEW.request_json, '$.now_ms'),
        json_extract(NEW.request_json, '$.now_ms')
    WHERE json_extract(NEW.result_json, '$.outcome') = 'published'
    ON CONFLICT(cache_key, node_id) DO UPDATE SET bytes = excluded.bytes,
        verified_at_ms = excluded.verified_at_ms, last_seen_at_ms = excluded.last_seen_at_ms;

    INSERT INTO cluster_fragment_index_heads (logical_cache_key, generation_cache_key, request_id, updated_at_ms)
    SELECT json_extract(NEW.request_json, '$.logical_key'), json_extract(NEW.request_json, '$.artifact.cache_key'),
        request_id, json_extract(NEW.request_json, '$.now_ms') FROM analysis_requests
    WHERE component = 'fragment_index' AND state = 'submitted'
        AND EXISTS (SELECT 1 FROM background_job_waiters interest
            WHERE interest.request_scope = 'analysis' AND interest.request_id = analysis_requests.request_id
              AND interest.state = 'pending'
              AND (interest.deadline_ms IS NULL OR interest.deadline_ms > json_extract(NEW.request_json, '$.now_ms'))
              AND (interest.retry_deadline_ms = 0 OR interest.retry_deadline_ms > json_extract(NEW.request_json, '$.now_ms')))
        AND result_cache_key = json_extract(NEW.request_json, '$.artifact.cache_key')
        AND json_extract(NEW.result_json, '$.outcome') = 'published'
        AND (force_rebuild = 1 OR expected_predecessor_generation = '')
        AND expected_predecessor_generation = COALESCE((SELECT generation_cache_key FROM cluster_fragment_index_heads
            WHERE logical_cache_key = json_extract(NEW.request_json, '$.logical_key')), '')
        AND NOT EXISTS (SELECT 1 FROM analysis_requests newer
            WHERE newer.file_id = analysis_requests.file_id AND newer.source_size = analysis_requests.source_size
                AND newer.source_mtime = analysis_requests.source_mtime AND newer.component = 'fragment_index'
                AND newer.target_node_id = analysis_requests.target_node_id
                AND newer.pipeline_version NOT LIKE 'coordination-contract:%'
                AND (newer.created_at_ms > analysis_requests.created_at_ms OR
                    (newer.created_at_ms = analysis_requests.created_at_ms AND newer.request_id > analysis_requests.request_id))
                AND newer.state IN ('queued','running','submitted','ready'))
    ORDER BY created_at_ms DESC, request_id DESC LIMIT 1
    ON CONFLICT(logical_cache_key) DO UPDATE SET generation_cache_key = excluded.generation_cache_key,
        request_id = excluded.request_id, updated_at_ms = excluded.updated_at_ms
    WHERE cluster_fragment_index_heads.generation_cache_key = (
        SELECT expected_predecessor_generation FROM analysis_requests WHERE request_id = excluded.request_id);

    INSERT INTO cluster_fragment_index_heads (logical_cache_key, generation_cache_key, request_id, updated_at_ms)
    SELECT json_extract(NEW.request_json, '$.logical_key'), json_extract(NEW.request_json, '$.artifact.cache_key'),
        '', json_extract(NEW.request_json, '$.now_ms')
    WHERE json_extract(NEW.result_json, '$.outcome') = 'published'
        AND json_extract(NEW.request_json, '$.logical_key') = json_extract(NEW.request_json, '$.artifact.cache_key')
    ON CONFLICT(logical_cache_key) DO NOTHING;

    UPDATE background_jobs SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
        owner_node_id = NULL, owner_boot_id = NULL, claim_id = NULL, lease_expires_ms = NULL,
        revision = revision + 1, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE id = json_extract(NEW.result_json, '$.job_id') AND json_extract(NEW.result_json, '$.outcome') = 'published';

    UPDATE background_job_waiters SET state = CASE
        WHEN deadline_ms <= json_extract(NEW.request_json, '$.now_ms') THEN 'cancelled'
        WHEN retry_deadline_ms > 0 AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms') THEN 'failed'
        WHEN target_node_id IS NULL
            OR target_node_id = json_extract(NEW.request_json, '$.token.node_id') THEN 'succeeded' ELSE 'awaiting_hydration' END,
        last_error_code = CASE WHEN retry_deadline_ms > 0 AND retry_deadline_ms <= json_extract(NEW.request_json, '$.now_ms')
            THEN 'index_retry_window_expired' ELSE last_error_code END,
        result_ref = json_extract(NEW.result_json, '$.result_ref'), updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE job_id = json_extract(NEW.result_json, '$.job_id') AND state = 'pending'
        AND json_extract(NEW.result_json, '$.outcome') = 'published';

    -- A target receipt is completed only by publication of verified bytes on
    -- that target. The original build's awaiting waiters are the durable
    -- delivery intent, including when scheduling was interrupted by a crash.
    UPDATE background_job_waiters SET state = 'succeeded', result_ref = json_extract(NEW.result_json, '$.result_ref'),
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE state = 'awaiting_hydration' AND (deadline_ms IS NULL OR deadline_ms > json_extract(NEW.request_json, '$.now_ms'))
        AND target_node_id = json_extract(NEW.request_json, '$.token.node_id')
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref, '$.artifact_kind') END = 'fragment_index'
        AND CASE WHEN json_valid(result_ref) THEN json_extract(result_ref, '$.artifact_key') END = json_extract(NEW.request_json, '$.artifact.cache_key')
        AND json_extract(NEW.result_json, '$.outcome') = 'published';

    UPDATE cluster_fragment_index_jobs SET state = 'ready', owner_node_id = NULL, lease_expires_ms = NULL,
        last_error_code = NULL, updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE cache_key = json_extract(NEW.request_json, '$.artifact.cache_key')
        AND target_node_id = json_extract(NEW.request_json, '$.token.node_id')
        AND state IN ('queued','running') AND json_extract(NEW.result_json, '$.outcome') = 'published';

    UPDATE analysis_attempts SET phase = 'published', terminal_code = NULL,
        phase_updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE (request_id, claim_epoch) IN (SELECT request_id, fence FROM analysis_requests
        WHERE state = 'submitted' AND component = 'fragment_index'
            AND result_cache_key = json_extract(NEW.request_json, '$.artifact.cache_key')
            AND target_node_id = json_extract(NEW.request_json, '$.token.node_id'))
        AND EXISTS (SELECT 1 FROM cluster_fragment_index_heads
            WHERE generation_cache_key = json_extract(NEW.request_json, '$.artifact.cache_key'))
        AND json_extract(NEW.result_json, '$.outcome') = 'published';
    UPDATE analysis_requests SET state = 'ready', last_error_code = NULL,
        updated_at_ms = json_extract(NEW.request_json, '$.now_ms')
    WHERE state = 'submitted' AND component = 'fragment_index'
        AND result_cache_key = json_extract(NEW.request_json, '$.artifact.cache_key')
        AND target_node_id = json_extract(NEW.request_json, '$.token.node_id')
        AND EXISTS (SELECT 1 FROM cluster_fragment_index_heads
            WHERE generation_cache_key = json_extract(NEW.request_json, '$.artifact.cache_key'))
        AND json_extract(NEW.result_json, '$.outcome') = 'published';
    -- Reproject after waiter settlement: the successful charged attempt remains
    -- visible in history even though it no longer owns a running lease.
    UPDATE background_jobs SET priority = priority
    WHERE id = json_extract(NEW.result_json, '$.job_id')
        AND json_extract(NEW.result_json, '$.outcome') = 'published';
    DELETE FROM background_job_fragment_commands WHERE id = NEW.id;
END;
-- next statement
CREATE TRIGGER job_dispatch_source_lease_receipt_insert AFTER INSERT ON background_source_service_grants
BEGIN
 INSERT INTO source_lease_receipt_sources(receipt_id,lease_id,library_id,source_path)
 SELECT NEW.receipt_id,scope.lease_id,scope.library_id,scope.source_path FROM job_dispatch_service_scopes scope
 WHERE json_extract(scope.result_json,'$.receipt_id')=NEW.receipt_id
 AND NOT EXISTS(SELECT 1 FROM source_lease_receipt_sources recorded
   WHERE recorded.receipt_id=NEW.receipt_id AND recorded.lease_id=scope.lease_id);
END;
-- next statement
CREATE TRIGGER job_dispatch_source_lease_receipt_update AFTER UPDATE ON background_source_service_grants
BEGIN
 INSERT INTO source_lease_receipt_sources(receipt_id,lease_id,library_id,source_path)
 SELECT NEW.receipt_id,scope.lease_id,scope.library_id,scope.source_path FROM job_dispatch_service_scopes scope
 WHERE json_extract(scope.result_json,'$.receipt_id')=NEW.receipt_id
 AND NOT EXISTS(SELECT 1 FROM source_lease_receipt_sources recorded
   WHERE recorded.receipt_id=NEW.receipt_id AND recorded.lease_id=scope.lease_id);
END;
-- next statement
CREATE TABLE job_dispatch_schema (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), version INTEGER NOT NULL CHECK (version = 1)) STRICT;
-- next statement
INSERT INTO job_dispatch_schema VALUES (1, 1);
