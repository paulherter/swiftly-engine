-- 0080: a series somebody took out of "next episode": it comes back with the next episode they watch.
-- Additive, re-runnable.
CREATE TABLE IF NOT EXISTS next_dismissed (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    content_key TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (user_id, content_key)
) STRICT, WITHOUT ROWID;
