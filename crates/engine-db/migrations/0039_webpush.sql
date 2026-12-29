-- 0039 (optional Web Push, PUSH-PLAN N5): one row per browser that wants the alerts of the inbox as
-- push messages. The endpoint and the keys of the browser are sealed (ChaCha20-Poly1305) in `sealed`;
-- `endpoint_hash` is only for "the same browser again" and `host` is what the list may show.
-- Additive and re-runnable.
CREATE TABLE IF NOT EXISTS webpush_sub (
    id BLOB NOT NULL PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    endpoint_hash TEXT NOT NULL,
    sealed BLOB NOT NULL,
    host TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_ok_at INTEGER,
    UNIQUE (user_id, endpoint_hash)
) STRICT;
CREATE INDEX IF NOT EXISTS webpush_sub_user ON webpush_sub(user_id);
