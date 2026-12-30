-- Files a scan added or changed, which fragment-index discovery examines
-- before its round-robin backlog. Replicated, so whichever node holds a
-- discovery slot sees what any node's scan published, and a restart loses
-- nothing. Filled by triggers on ordinary publication (an insert into
-- `files`, or `scanned_at`, the intent column every scanner upsert and
-- ApplyProbeJob write; grafts and backfills do not), and settled by
-- discovery once it has examined the file. A backup import clears what its
-- inserts noted (hiqlite_import.rs): an import publishes nothing.
-- `noted_at` is the publication's own `scanned_at`, so replicated apply stays
-- deterministic. `revision` rises on every publication, and a settle is fenced
-- on it, so a file published again while discovery examined it stays fresh
-- even within the same second.
-- Additive: its own marker, no schema version bump on either store.
CREATE TABLE IF NOT EXISTS fragment_index_fresh_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL CHECK(version>=1)
) STRICT;
-- next statement
INSERT INTO fragment_index_fresh_schema VALUES(1,1) ON CONFLICT DO NOTHING;
-- next statement
CREATE TABLE IF NOT EXISTS fragment_index_fresh_r1 (
    file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    noted_at INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1
) STRICT;
-- next statement
CREATE INDEX IF NOT EXISTS fragment_index_fresh_r1_order
    ON fragment_index_fresh_r1(noted_at, file_id);
-- next statement
CREATE TRIGGER IF NOT EXISTS fragment_index_fresh_r1_file_insert
AFTER INSERT ON files
BEGIN
 INSERT INTO fragment_index_fresh_r1(file_id, noted_at) VALUES(NEW.id, NEW.scanned_at)
 ON CONFLICT(file_id) DO UPDATE SET noted_at = excluded.noted_at,
  revision = fragment_index_fresh_r1.revision + 1;
END;
-- next statement
CREATE TRIGGER IF NOT EXISTS fragment_index_fresh_r1_file_published
AFTER UPDATE OF scanned_at ON files
BEGIN
 INSERT INTO fragment_index_fresh_r1(file_id, noted_at) VALUES(NEW.id, NEW.scanned_at)
 ON CONFLICT(file_id) DO UPDATE SET noted_at = excluded.noted_at,
  revision = fragment_index_fresh_r1.revision + 1;
END;
-- next statement
CREATE TRIGGER IF NOT EXISTS fragment_index_fresh_r1_file_delete
BEFORE DELETE ON files
BEGIN
 DELETE FROM fragment_index_fresh_r1 WHERE file_id = OLD.id;
END;
