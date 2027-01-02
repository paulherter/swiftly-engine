-- 0081: playlists that fill themselves: what belongs in the list (JSON, `ListRule`) in place of entries.
-- Additive, re-runnable.
CREATE TABLE IF NOT EXISTS playlist_rule (
    playlist_id BLOB PRIMARY KEY REFERENCES playlist(id) ON DELETE CASCADE,
    rule TEXT NOT NULL
) STRICT, WITHOUT ROWID;
