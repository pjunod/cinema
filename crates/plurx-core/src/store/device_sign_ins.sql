-- Device sign-in: a device that is not signed in shows a short code, and
-- someone already signed in approves it from another device. One row is one
-- request. Only SHA-256 digests of the code and of the new device's secret are
-- stored. The result is an ordinary row in `tokens`, written by the redemption
-- and never earlier, so nothing here is itself a credential. An independently
-- recognized extension: it creates only its own objects.
CREATE TABLE IF NOT EXISTS device_sign_ins_schema (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    version INTEGER NOT NULL CHECK (version = 1)
) STRICT;
-- next statement
CREATE TABLE IF NOT EXISTS device_sign_ins (
    id TEXT PRIMARY KEY,
    secret_hash TEXT NOT NULL,
    code_hash TEXT NOT NULL UNIQUE,
    device TEXT,
    address TEXT NOT NULL,
    address_key TEXT NOT NULL,
    address_proxied INTEGER NOT NULL CHECK (address_proxied IN (0, 1)),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    claimed_user_id INTEGER REFERENCES users(id) ON DELETE CASCADE,
    claimed_token_hash TEXT,
    claimed_at INTEGER,
    approved_at INTEGER,
    denied_at INTEGER,
    redeemed_at INTEGER
) STRICT;
-- next statement
CREATE INDEX IF NOT EXISTS device_sign_ins_expiry ON device_sign_ins(expires_at);
-- next statement
CREATE INDEX IF NOT EXISTS device_sign_ins_claimant ON device_sign_ins(claimed_user_id);
-- next statement
INSERT OR IGNORE INTO device_sign_ins_schema (singleton, version) VALUES (1, 1);
