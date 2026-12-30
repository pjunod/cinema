-- The Activity view's "later run" lookups (background_jobs_observation.rs:
-- `later_run_ctes` and the request-failure CTE) find, for each retained
-- failure, the newer runs of the same work. Without these indexes each
-- failure scanned every job of its kind (the dedupe index is partial, live
-- states only) and every analysis request, on every overview poll.
CREATE INDEX IF NOT EXISTS background_jobs_later_run
    ON background_jobs(kind, dedupe_key, created_at_ms);
-- next statement
CREATE INDEX IF NOT EXISTS analysis_requests_later_run
    ON analysis_requests(component, file_id, source_size, source_mtime, created_at_ms);
