-- Hiqlite playback viewer refresh resolves both local and sharing
-- principals. Their persisted owner-key checks are carried into dispatch.
DROP TRIGGER job_dispatch_background_analysis_viewer_refresh;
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
          JOIN media_sessions session ON ((session.principal_kind = 'local'
                AND session.user_id = json_extract(waiter.consumer_ref, '$.user_id'))
             OR (session.principal_kind = 'sharing'
                AND session.owner_key = json_extract(waiter.consumer_ref, '$.owner_key')))
            AND session.playback_id = json_extract(waiter.consumer_ref, '$.playback_id')
            AND json_extract(session.recipe_json, '$.request.file_id') = json_extract(waiter.consumer_ref, '$.file_id')
          JOIN media_playback_pointers pointer ON pointer.owner_key = session.owner_key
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
