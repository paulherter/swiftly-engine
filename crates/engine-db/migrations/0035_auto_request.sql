-- 0035 (Swiftly Wish): titles of the outside catalogue (TMDB) on a user's watchlist, and the
-- request the watchlist made for one. Additive and re-runnable (IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS watch_title (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    media_kind TEXT NOT NULL,
    tmdb_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    year INTEGER,
    poster TEXT,
    created_at INTEGER NOT NULL,
    request_id BLOB REFERENCES request(id) ON DELETE SET NULL,
    PRIMARY KEY (user_id, media_kind, tmdb_id)
) STRICT;
CREATE INDEX IF NOT EXISTS watch_title_request ON watch_title(request_id) WHERE request_id IS NOT NULL;
