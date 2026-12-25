-- A movie or show's own artwork logo (TMDB's wordmark), and that TMDB was
-- asked. One row per item, fenced to the TMDB id it was asked for: readers
-- join the current `items` row, so a rematched title's old logo is never read
-- and the title is asked again, also when a node that does not know this table
-- did the rematch. `filename` is NULL when there is no logo to show;
-- `retry_at` is when to ask again, NULL when the answer stands. Additive: its
-- own marker, no schema version bump on either store.
CREATE TABLE IF NOT EXISTS title_logos_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL CHECK(version>=1)
) STRICT;
-- next statement
INSERT INTO title_logos_schema VALUES(1,1) ON CONFLICT DO NOTHING;
-- next statement
CREATE TABLE IF NOT EXISTS title_logos_r1 (
    item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    tmdb_id INTEGER NOT NULL,
    filename TEXT,
    checked_at INTEGER NOT NULL,
    retry_at INTEGER
) STRICT;
