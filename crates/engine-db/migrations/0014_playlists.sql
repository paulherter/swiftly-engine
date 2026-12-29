-- 0014 (PL-1): playlists. They live apart from scan data: a rescan, a moved file or a removed
-- library never touches these rows. An entry points at an item by id (no foreign key, so an item
-- row that goes away leaves the entry in place); `content_key` finds the item again when its id is
-- gone. Only the person's removal deletes a playlist (the owner row cascades).
CREATE TABLE IF NOT EXISTS playlist (
    id BLOB PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    media_type TEXT NOT NULL,
    created_at INT NOT NULL,
    updated_at INT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS playlist_user ON playlist(user_id, name);
CREATE TABLE IF NOT EXISTS playlist_entry (
    id BLOB PRIMARY KEY,
    playlist_id BLOB NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
    pos INT NOT NULL,
    item_id BLOB NOT NULL,
    content_key TEXT NOT NULL,
    added_at INT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS playlist_entry_pos ON playlist_entry(playlist_id, pos);
