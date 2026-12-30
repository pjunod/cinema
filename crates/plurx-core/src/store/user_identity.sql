-- The highest ID a deleted account ever had. `users.id` is a plain rowid, so
-- without this the next account takes over the ID of a deleted newest one, and
-- with it whatever history still names that ID. The database keeps the mark
-- itself, so it also covers a node that does not know this table. Additive:
-- its own marker, no schema version bump on either store.
CREATE TABLE IF NOT EXISTS user_identity_schema (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    version INTEGER NOT NULL CHECK(version>=1)
) STRICT;
-- next statement
INSERT INTO user_identity_schema VALUES(1,1) ON CONFLICT DO NOTHING;
-- next statement
CREATE TABLE IF NOT EXISTS user_identity_r1 (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    retired_through INTEGER NOT NULL CHECK(retired_through>=0)
) STRICT;
-- next statement
INSERT INTO user_identity_r1 VALUES(1,0) ON CONFLICT DO NOTHING;
-- next statement
CREATE TRIGGER IF NOT EXISTS user_identity_retire_r1 AFTER DELETE ON users BEGIN
    UPDATE user_identity_r1 SET retired_through=OLD.id
     WHERE singleton=1 AND retired_through<OLD.id;
END;
-- next statement
CREATE TRIGGER IF NOT EXISTS user_identity_no_reuse_r1 AFTER INSERT ON users
WHEN EXISTS(SELECT 1 FROM user_identity_r1 WHERE singleton=1 AND retired_through>=NEW.id) BEGIN
    SELECT RAISE(ABORT,'user ID belongs to a deleted account');
END;
