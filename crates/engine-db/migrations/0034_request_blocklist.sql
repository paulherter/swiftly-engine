-- 0034 (Swiftly Wish): titles nobody may request. One row per kind and TMDB or TVDB id.
-- Additive and re-runnable (IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS request_blocklist (
    id BLOB NOT NULL PRIMARY KEY,
    media_kind TEXT NOT NULL,
    tmdb_id INTEGER,
    tvdb_id INTEGER,
    title TEXT NOT NULL,
    reason TEXT,
    created_by BLOB NOT NULL,
    created_at INTEGER NOT NULL,
    CHECK (tmdb_id IS NOT NULL OR tvdb_id IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS request_blocklist_tmdb
    ON request_blocklist(media_kind, tmdb_id) WHERE tmdb_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS request_blocklist_tvdb
    ON request_blocklist(media_kind, tvdb_id) WHERE tvdb_id IS NOT NULL;

-- The Sonarr language profile an admin picks when approving a request. A side table so the script
-- can run again (SQLite has no ADD COLUMN IF NOT EXISTS; see 0020).
CREATE TABLE IF NOT EXISTS request_language_profile (
    request_id BLOB NOT NULL PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,
    language_profile_id INTEGER NOT NULL
) STRICT;
