-- Apply-path indexes: lookups that replicated writes make on every node.
--
-- Hiqlite applies run serially on every node, so a slow apply delays the
-- node's quorum proof and can fence playback. Each index below serves a
-- lookup that, without it, walks or rebuilds an index over a whole table on
-- every matching apply. None changes any statement's result.
--
-- `analysis_requests_source_identity` serves the source-identity probe in
-- `background_predictions_sync` (file, size, mtime, component, pipeline
-- version and an active-or-ready state). Without it that probe searches
-- `analysis_requests_status` by state and filters every queued, running,
-- submitted and ready request.
--
-- `cluster_fragment_index_heads_generation` serves every lookup of a head by
-- its generation key: the files delete and size/mtime triggers, the publish
-- command trigger and the fragment prune. Without it SQLite builds an
-- automatic index over all heads on each use.
--
-- `cluster_fragment_index_jobs_file` serves the files delete and size/mtime
-- triggers, which find a file's fragment jobs by `file_id`.
--
-- An independently recognized extension: it creates only its own objects.
CREATE TABLE IF NOT EXISTS apply_indexes_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version = 1)
) STRICT;
-- next statement
CREATE INDEX IF NOT EXISTS analysis_requests_source_identity
    ON analysis_requests(file_id, source_size, source_mtime, component, pipeline_version, state);
-- next statement
CREATE INDEX IF NOT EXISTS cluster_fragment_index_heads_generation
    ON cluster_fragment_index_heads(generation_cache_key);
-- next statement
CREATE INDEX IF NOT EXISTS cluster_fragment_index_jobs_file
    ON cluster_fragment_index_jobs(file_id);
-- next statement
INSERT OR IGNORE INTO apply_indexes_schema (singleton, version) VALUES (1, 1);
