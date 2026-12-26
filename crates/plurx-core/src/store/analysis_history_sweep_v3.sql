-- Version 3: repeats of a failed forced rebuild go at the next run of the
-- same work, and history for a removed node is no longer protected.
--
-- Version 2's rule stands: one protected row per (file, component, target),
-- everything else past 30 days or beyond the group's 20 newest. That group
-- is coarser than the work: one file has a request per copy-video identity,
-- and an ordinary failed request is the marker that stops discovery asking
-- for that identity again. Deleting a superseded ordinary row at once would
-- let two failing identities of one file remove each other's marker and run
-- for ever, so ordinary rows keep the 30-day / 20-newest wait.
--
-- * Forced repeats: an admin retry is a forced rebuild under a generation of
--   its own (a fresh UUID), so its failed row marks nothing. When a request
--   becomes ready or failed, older failed forced rebuilds of the same file
--   revision, component, pipeline, video identity and target go with it.
--   A row whose fragment-index job still exists waits out the 30 days: the
--   catalogue prune (FRAGMENT_PRUNE_TERMINAL_JOBS) removes a failed job of a
--   current source only through its forced request. The read is NEW's own
--   group, which the trim before it has just bounded.
-- * Removed targets: a request for a node fenced as removed is never worked
--   for, so the rule also allows its group's protected row, at the same age
--   or rank as any other. The fence is written while a removal is pending
--   and a removal can be rolled back (or the node can join again); the cost
--   is that each failed marker already swept is asked for once more.
--
-- The insert trigger keeps version 2's text: a request inserted already
-- terminal ran nothing, and a store import must keep every row it copies.
--
-- The command dispatch extension drops and recreates the version 2 trigger to
-- keep its creation order, so this version installs after it in both stores.
DROP TRIGGER analysis_requests_bound_terminal_history;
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
                  OR newer.request_id > analysis_requests.request_id))
         OR EXISTS (SELECT 1 FROM settings
              WHERE settings.key = 'internal.cluster_job_owner_removed.' || analysis_requests.target_node_id));
    -- Older failed forced rebuilds of exactly the work NEW just ran, whether
    -- NEW finished it or failed again. A cancelled run answers nothing.
    DELETE FROM analysis_requests
     WHERE rowid IN (
           SELECT repeat.rowid FROM analysis_requests repeat
                  INDEXED BY analysis_requests_terminal_generation
            WHERE NEW.state IN ('ready', 'failed')
              AND repeat.file_id = NEW.file_id
              AND repeat.component = NEW.component
              AND repeat.target_node_id = NEW.target_node_id
              AND repeat.updated_at_ms < NEW.updated_at_ms
              AND repeat.state IN ('ready', 'failed', 'cancelled')
              AND +repeat.state = 'failed'
              AND +repeat.force_rebuild = 1
              AND +repeat.source_size = NEW.source_size
              AND +repeat.source_mtime = NEW.source_mtime
              AND +repeat.pipeline_version = NEW.pipeline_version
              AND +repeat.video_identity = NEW.video_identity
              AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                    WHERE job.cache_key = repeat.result_cache_key
                      AND job.target_node_id = repeat.target_node_id));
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
                  OR newer.request_id > analysis_requests.request_id))
         OR EXISTS (SELECT 1 FROM settings
              WHERE settings.key = 'internal.cluster_job_owner_removed.' || analysis_requests.target_node_id));
END;
-- next statement
-- Repeats already stored go once, by the transition's rule: the newest ready
-- or failed run of the work stays.
DELETE FROM analysis_requests
 WHERE rowid IN (
       SELECT repeat.rowid FROM analysis_requests repeat
        WHERE repeat.state = 'failed'
          AND repeat.force_rebuild = 1
          AND NOT EXISTS (SELECT 1 FROM cluster_fragment_index_jobs job
                WHERE job.cache_key = repeat.result_cache_key
                  AND job.target_node_id = repeat.target_node_id)
          AND EXISTS (SELECT 1 FROM analysis_requests newer
                INDEXED BY analysis_requests_terminal_generation
                WHERE newer.file_id = repeat.file_id
                  AND newer.component = repeat.component
                  AND newer.target_node_id = repeat.target_node_id
                  AND newer.updated_at_ms > repeat.updated_at_ms
                  AND newer.state IN ('ready', 'failed', 'cancelled')
                  AND +newer.state <> 'cancelled'
                  AND +newer.source_size = repeat.source_size
                  AND +newer.source_mtime = repeat.source_mtime
                  AND +newer.pipeline_version = repeat.pipeline_version
                  AND +newer.video_identity = repeat.video_identity));
-- next statement
DROP TABLE analysis_history_sweep_schema;
-- next statement
CREATE TABLE analysis_history_sweep_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version IN (1, 2, 3))
) STRICT;
-- next statement
INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 3);
