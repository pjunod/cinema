-- Authored HDR10+ (SMPTE ST 2094-40) in Dolby Vision titles with an HDR10
-- base: one row per file, what the first frame of its base layer showed,
-- fenced to the file identity it read. A Dolby Vision file's label is its
-- Dolby Vision label, so a hybrid that also carries HDR10+ of its own is
-- recorded here rather than in `files.hdr_format`. Readers join the current
-- `files` row, so a replaced file's row is never read and the file is
-- observed again. Additive: its own marker, no schema version bump on either
-- store.
CREATE TABLE IF NOT EXISTS hdr10plus_authored_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL CHECK(version>=1)
) STRICT;
-- next statement
INSERT INTO hdr10plus_authored_schema VALUES(1,1) ON CONFLICT DO NOTHING;
-- next statement
CREATE TABLE IF NOT EXISTS hdr10plus_authored_r1 (
    file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    size INTEGER NOT NULL,
    mtime INTEGER NOT NULL,
    authored INTEGER NOT NULL CHECK(authored IN (0, 1)),
    observed_at INTEGER NOT NULL
) STRICT;
