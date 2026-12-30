-- The nearby prompt of a device sign-in. A row means the request may be offered
-- to signed-in devices on the same home network; `closed_at` is set once
-- somebody picked a wrong number, and ends the prompt for good while the
-- request's code keeps working.
CREATE TABLE IF NOT EXISTS device_sign_in_nearby (
    sign_in_id TEXT PRIMARY KEY REFERENCES device_sign_ins(id) ON DELETE CASCADE,
    closed_at INTEGER
) STRICT;
