-- Access tokens: personal access tokens and API-key expiry.
--
-- A personal access token is a named login credential an account mints for
-- itself. It is deliberately not a row in `tokens`: every native lookup by a
-- binary older than this table, during a rolling upgrade, reads `tokens` and
-- so never finds one, and refuses it rather than accepting it as an ordinary
-- sign-in without its expiry. `password_digest` is the SHA-256 of the
-- account's password hash at minting; authentication requires it to match
-- the account's current hash, so any password change ends every token,
-- whichever binary made the change.
--
-- `access_tokens_key_expiry` is an optional end date for an API key, beside
-- `api_keys` rather than a new column in it, for the same reason: an older
-- binary keeps inserting and reading `api_keys` exactly as it does today.
-- An independently recognized extension: it creates only its own objects.
CREATE TABLE IF NOT EXISTS access_tokens_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version = 1)
) STRICT;
-- next statement
CREATE TABLE IF NOT EXISTS access_tokens_personal (
    token_hash TEXT PRIMARY KEY CHECK (length(token_hash) = 64),
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    password_digest TEXT NOT NULL CHECK (length(password_digest) = 64),
    created_at INTEGER NOT NULL,
    last_used_at INTEGER,
    expires_at INTEGER
) STRICT;
-- next statement
CREATE INDEX IF NOT EXISTS access_tokens_personal_user
    ON access_tokens_personal(user_id);
-- next statement
CREATE TABLE IF NOT EXISTS access_tokens_key_expiry (
    key_id INTEGER PRIMARY KEY REFERENCES api_keys(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL
) STRICT;
-- next statement
INSERT OR IGNORE INTO access_tokens_schema (singleton, version) VALUES (1, 1);
