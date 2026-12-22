-- Version 2: the sweep carries the whole terminal-history retention rule,
-- and the hourly `prune_analysis_requests` command is gone.
--
-- The prune ranked every terminal request three times (ROW_NUMBER over
-- file, component and target; again with the rebuild flag; again over the
-- full identity) and deleted the oldest 256 of the rows that were past 30
-- days or beyond the 20 newest of their (file, component, target), and that
-- were also a forced rebuild, superseded or no longer matched their file.
-- Each producing node issued it hourly as a replicated write, so every node
-- applied three sorts of all terminal history: 140-370 ms on a production
-- copy of 29,000 terminal requests, to delete nothing. Proving that nothing
-- qualifies touches every terminal row, so no index makes it proportional.
--
-- The rule reduces to one protected row per (file, component, target): a
-- terminal request survives the rule only while it is not a forced rebuild,
-- its source still matches the file, and no newer terminal non-forced
-- request (by `updated_at_ms`, then `request_id`) shares its file, component
-- and target. (The prune's identity rank was redundant: a newer row of the
-- same identity is a newer row of the same file, component and target.)
--
-- * Past 30 days: the cursor sweep of version 1 applies the rule to its
--   window of 64 requests, with the coarser supersession probe in place of
--   the identity probe. It still never deletes the request that fired it.
-- * The 20 newest: a (file, component, target) gains a terminal request
--   only when one of its requests becomes terminal, so the trigger trims
--   that request's own group to its 20 newest there, deleting beyond them
--   only what the rule allows. A request inserted already terminal does the
--   same through `analysis_requests_bound_terminal_generations`.
--
-- Only a transition into a terminal state fires the trigger. A statement
-- that changes many rows runs it once per row, and a delete must never
-- reach a row the same statement has yet to change: its own triggers would
-- not fire and the statement's count would drop. Every statement that moves
-- requests into a terminal state changes only active ones, and the trigger
-- deletes only terminal ones. (Version 1 also fired on terminal-to-terminal
-- updates, where the window could delete an unreached row.) Such an update,
-- like a retire, can change which rows lie beyond the 20 newest of a group
-- but never how many there are; what it makes deletable goes at the group's
-- next transition, or past 30 days in the cursor's lap.
--
-- Deletion is driven by terminal transitions instead of the hour: the rows
-- that go are the ones the prune deleted, at the next transition in their
-- group (beyond 20) or within one lap of the cursor (past 30 days).
--
-- Every probe goes through `analysis_requests_terminal_generation`, named in
-- the text: planner statistics are node-local and every node applies this.
-- A trigger's DELETE cannot name an index, so the trim deletes by rowid,
-- which every plan seeks.
CREATE INDEX analysis_requests_terminal_generation
    ON analysis_requests(file_id, component, target_node_id, updated_at_ms, request_id)
    WHERE state IN ('ready', 'failed', 'cancelled');
-- next statement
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
CREATE TRIGGER analysis_requests_bound_terminal_generations
AFTER INSERT ON analysis_requests
WHEN NEW.state IN ('ready', 'failed', 'cancelled')
BEGIN
    -- The same trim as the transition trigger's first statement.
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
END;
-- next statement
-- Groups already beyond 20 (none on the production copy: at most 16) are
-- trimmed once, exactly as the prune would have.
DELETE FROM analysis_requests
 WHERE request_id IN (
       SELECT request_id FROM (
         SELECT request_id, ROW_NUMBER() OVER (
                  PARTITION BY file_id, component, target_node_id
                  ORDER BY updated_at_ms DESC, request_id DESC) AS generation_rank
           FROM analysis_requests
          WHERE state IN ('ready', 'failed', 'cancelled'))
        WHERE generation_rank > 20)
   AND (force_rebuild = 1
     OR NOT EXISTS (SELECT 1 FROM files
          WHERE files.id = analysis_requests.file_id
            AND files.size = analysis_requests.source_size
            AND files.mtime = analysis_requests.source_mtime)
     OR EXISTS (SELECT 1 FROM analysis_requests newer
          WHERE newer.file_id = analysis_requests.file_id
            AND newer.component = analysis_requests.component
            AND newer.target_node_id = analysis_requests.target_node_id
            AND newer.state IN ('ready', 'failed', 'cancelled')
            AND newer.force_rebuild = 0
            AND (newer.updated_at_ms > analysis_requests.updated_at_ms
              OR (newer.updated_at_ms = analysis_requests.updated_at_ms
                AND newer.request_id > analysis_requests.request_id))));
-- next statement
DROP TABLE analysis_history_sweep_schema;
-- next statement
CREATE TABLE analysis_history_sweep_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version IN (1, 2))
) STRICT;
-- next statement
INSERT INTO analysis_history_sweep_schema (singleton, version) VALUES (1, 2);
