-- 0064 (playlists from a file): which playlist came from which list, every song the list had, and the request for those that
-- are not there. They are not entries of the playlist: whoever reads `playlist_entry` sees only real songs. A song without its
-- track stands behind `gap` entries of the playlist, `ord` orders those at one place; once it is there `entry_id` names its
-- entry. A playlist that is deleted leaves the import as long as requests of it are on their way. Additive and re-runnable.
CREATE TABLE IF NOT EXISTS playlist_import (
    id BLOB PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    playlist_id BLOB REFERENCES playlist(id) ON DELETE SET NULL,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    group_state TEXT NOT NULL DEFAULT 'none',
    approved_by BLOB,
    held TEXT,
    asked_at INT,
    created_at INT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS playlist_import_user ON playlist_import(user_id);
CREATE INDEX IF NOT EXISTS playlist_import_playlist ON playlist_import(playlist_id);
CREATE TABLE IF NOT EXISTS playlist_import_song (
    id BLOB PRIMARY KEY,
    import_id BLOB NOT NULL REFERENCES playlist_import(id) ON DELETE CASCADE,
    song_key TEXT NOT NULL,
    gap INT NOT NULL,
    ord INT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT NOT NULL,
    artists TEXT NOT NULL,
    album TEXT NOT NULL,
    isrc TEXT,
    duration_ms INT,
    state TEXT NOT NULL,
    entry_id BLOB,
    asked INT NOT NULL DEFAULT 0,
    recording TEXT,
    request_id BLOB,
    own INT NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX IF NOT EXISTS playlist_import_song_place ON playlist_import_song(import_id, gap, ord);
CREATE INDEX IF NOT EXISTS playlist_import_song_open ON playlist_import_song(state, import_id) WHERE state <> 'here';
CREATE INDEX IF NOT EXISTS playlist_import_song_request ON playlist_import_song(request_id) WHERE request_id IS NOT NULL;
