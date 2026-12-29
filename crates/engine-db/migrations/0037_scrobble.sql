-- 0037 (scrobbling, D14): the per-person links to ListenBrainz and Last.fm and the queue of
-- listens still to be sent. `secret_sealed` is the user token or session key sealed with the master
-- key. Queue rows go with the account and with the user. Additive.
CREATE TABLE IF NOT EXISTS scrobble_account (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    secret_sealed BLOB NOT NULL,
    username TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    linked_at INTEGER NOT NULL,
    last_ok_at INTEGER,
    last_error TEXT,
    PRIMARY KEY (user_id, service)
) STRICT;
CREATE TABLE IF NOT EXISTS scrobble_queue (
    id BLOB NOT NULL PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    service TEXT NOT NULL,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_error TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS scrobble_queue_due ON scrobble_queue(next_at);
