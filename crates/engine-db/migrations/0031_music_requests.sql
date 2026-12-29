-- 0030 (music requests): music is its own request area. Its requests live in `music_request`,
-- never as rows in `request`; rights and quota are settings (`music_requests.rights.*`,
-- `music_requests.quota`), so they need no table.
CREATE TABLE IF NOT EXISTS music_request (
    id BLOB PRIMARY KEY,
    user_id BLOB NOT NULL,
    kind TEXT NOT NULL,
    mbid TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT,
    state TEXT NOT NULL,
    approved_by BLOB,
    created_at INT NOT NULL,
    updated_at INT NOT NULL,
    error TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS music_request_user ON music_request(user_id, created_at);
CREATE INDEX IF NOT EXISTS music_request_mbid ON music_request(kind, mbid);
