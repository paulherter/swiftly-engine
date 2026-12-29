-- 0047 (playlists from the tree): an `.m3u`/`.m3u8` file in a music library, read by the scan.
-- Library-scoped (a playlist of the library, not of one person), in side tables: the scan has no
-- user. `rel_path` is the path of the list file below its library root. `missing` counts the
-- lines that matched no track of the library. Entries keep the list's order and go with their
-- track (ON DELETE CASCADE). Additive; rows are written by the scan.
CREATE TABLE IF NOT EXISTS tree_playlist (
    id BLOB NOT NULL PRIMARY KEY,
    library_id BLOB NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    name TEXT NOT NULL,
    missing INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL,
    UNIQUE (library_id, rel_path)
) STRICT;
CREATE TABLE IF NOT EXISTS tree_playlist_entry (
    playlist_id BLOB NOT NULL REFERENCES tree_playlist(id) ON DELETE CASCADE,
    pos INTEGER NOT NULL,
    item_id BLOB NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    PRIMARY KEY (playlist_id, pos)
) STRICT;
