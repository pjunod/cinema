-- Terminal analysis-request history, swept a window at a time.
--
-- `analysis_requests_bound_terminal_history` used to rebuild the whole
-- candidate list (every terminal request, ordered by `updated_at_ms`) and
-- delete COUNT(terminal) - 8192 of them on each transition to ready, failed
-- or cancelled. Most terminal requests are current rather than candidates,
-- so the count never fell to the bound and every terminal transition, one
-- per row on a bulk cancel, rescanned all of them inside a replicated apply
-- that every node runs serially.
--
-- The trigger keeps its name and its candidate predicate: a terminal request
-- goes when it was a forced rebuild, when its source no longer matches the
-- file, or when a newer terminal request (by `updated_at_ms`, then
-- `request_id`) carries the same identity. Each firing examines only the
-- next 64 requests in `request_id` order after a replicated cursor, wrapping
-- to the start when fewer remain, so a request that becomes a candidate goes
-- within one full cycle of the cursor once it is old enough. The old 8192
-- floor is gone, and with it the de facto retention small installs had:
-- retention is now a candidate older than 30 days by the firing
-- transition's clock (`NEW.updated_at_ms`, the replicated value), the same
-- age arm `prune_analysis_requests` applies (ANALYSIS_RETENTION_MS). Enqueue
-- admission reads recent terminal rows (a ready forced rebuild refuses a
-- second blank force), so a young candidate must survive. The prune's
-- other arm, more than 20 generations of one file, stays with the prune.
-- The request whose transition fired the trigger is never deleted by it.
--
-- The cursor moves first, from the window as it stands before any delete,
-- and the delete reads the window the cursor recorded. Every statement is
-- deterministic (ordered by the primary key, no clock or random), because
-- each node applies it.
--
-- An independently recognized extension: it creates its own two tables and
-- replaces the trigger it is named for.
CREATE TABLE IF NOT EXISTS analysis_history_sweep_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version = 1)
) STRICT;
-- next statement
-- The one cursor row. `after_request_id` is where the next window starts
-- (exclusive, and '' is before every request). `window_after` and
-- `window_through` are the bounds of the window the latest firing examined
-- (`window_through` NULL: the window was empty).
CREATE TABLE IF NOT EXISTS analysis_history_sweep (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    after_request_id TEXT NOT NULL,
    window_after TEXT NOT NULL,
    window_through TEXT
) STRICT;
-- next statement
INSERT INTO analysis_history_sweep (id, after_request_id, window_after, window_through)
VALUES (1, '', '', NULL) ON CONFLICT (id) DO NOTHING;
-- next statement
DROP TRIGGER IF EXISTS analysis_requests_bound_terminal_history;
-- next statement
CREATE TRIGGER analysis_requests_bound_terminal_history
AFTER UPDATE OF state ON analysis_requests
WHEN NEW.state IN ('ready', 'failed', 'cancelled')
BEGIN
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
    -- The candidates in that window older than 30 days, found by primary
    -- key: the unary plus keeps the state, age and rebuild terms off every
    -- other index.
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
              WHERE newer.state IN ('ready', 'failed', 'cancelled')
                AND newer.force_rebuild = 0
                AND newer.file_id = analysis_requests.file_id
                AND newer.source_size = analysis_requests.source_size
                AND newer.source_mtime = analysis_requests.source_mtime
                AND newer.component = analysis_requests.component
                AND newer.pipeline_version = analysis_requests.pipeline_version
                AND newer.requested_generation = analysis_requests.requested_generation
                AND newer.target_node_id = analysis_requests.target_node_id
                AND (newer.updated_at_ms > analysis_requests.updated_at_ms
                  OR (newer.updated_at_ms = analysis_requests.updated_at_ms
                    AND newer.request_id > analysis_requests.request_id))));
END;
-- next statement
INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 1)
ON CONFLICT (singleton) DO NOTHING;
