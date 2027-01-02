-- 0073: plays an app hands in later with the time they were heard (Subsonic `scrobble`, `POST /me/plays`).
-- An app that never saw our answer sends the same play again: one row per person, song and time. Additive.
CREATE TABLE IF NOT EXISTS heard_play (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    content_key TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (user_id, content_key, at)
) STRICT, WITHOUT ROWID;
