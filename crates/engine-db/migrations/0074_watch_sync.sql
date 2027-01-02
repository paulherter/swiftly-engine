-- 0074: a person's link to a service that keeps what they watched (Simkl). `secret_sealed` holds the two tokens
-- sealed with the master key, `snapshot` the service's own timestamps of the last complete pull. `watch_ref` is
-- what both sides are known to hold: a title is marked or sent once and never again, so nothing goes back and
-- forth and an unmark here stays. `waiting` = watched there, not in the library yet. Additive.
CREATE TABLE IF NOT EXISTS watch_link (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    secret_sealed BLOB NOT NULL,
    expires_at INTEGER NOT NULL,
    username TEXT,
    state TEXT NOT NULL,
    snapshot TEXT,
    linked_at INTEGER NOT NULL,
    last_ok_at INTEGER,
    last_error TEXT,
    PRIMARY KEY (user_id, service)
) STRICT;
CREATE TABLE IF NOT EXISTS watch_ref (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    ref TEXT NOT NULL,
    at INTEGER,
    waiting INTEGER NOT NULL,
    PRIMARY KEY (user_id, service, ref)
) STRICT, WITHOUT ROWID;
