-- Generated HDR10+ (SMPTE ST 2094-40) for Dolby Vision titles delivered as
-- HDR10 to displays with no known peak: one row per file, the per-shot
-- messages the title scan wrote (`crate::transcode::hdr10plus_scan`), fenced
-- to the file identity it scanned. Readers join the current `files` row, so a
-- replaced file's row is never served. A scan that failed keeps its row with
-- the reason, so it is not retried until the file or the scan version
-- changes. Additive: its own marker, no schema version bump on either store.
CREATE TABLE IF NOT EXISTS hdr10plus_generated_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL CHECK(version>=1)
) STRICT;
-- next statement
INSERT INTO hdr10plus_generated_schema VALUES(1,1) ON CONFLICT DO NOTHING;
-- next statement
CREATE TABLE IF NOT EXISTS hdr10plus_generated_r1 (
    file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    version TEXT NOT NULL CHECK(length(version) BETWEEN 1 AND 64),
    digest TEXT NOT NULL CHECK(length(digest) <= 64),
    time_base TEXT NOT NULL CHECK(length(time_base) BETWEEN 3 AND 32),
    shots TEXT NOT NULL CHECK(length(shots) <= 8388608),
    failure TEXT CHECK(failure IS NULL OR length(failure) <= 1024),
    updated_at INTEGER NOT NULL
) STRICT;
