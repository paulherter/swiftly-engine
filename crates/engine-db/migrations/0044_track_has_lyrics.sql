-- 0044 (lyrics): which tracks have lyrics the apps can ask for (a sidecar `.lrc`/`.elrc`/`.txt`
-- next to the file or lyrics in its tags), set by the scan, read into `HasLyrics` of the Jellyfin
-- DTO and `hasLyrics` of the Swiftly track row without opening a file per list row. A row in a
-- side table, not a column (SQLite has no ADD COLUMN IF NOT EXISTS, and migrations must be able to
-- run again). Tracks whose stored tags already hold lyrics start with a row; sidecars are found by
-- the next scan (the walk now lists them, so the folder fingerprint changes).
CREATE TABLE IF NOT EXISTS track_lyrics (
    item_id BLOB NOT NULL PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE
) STRICT;
INSERT OR IGNORE INTO track_lyrics(item_id)
    SELECT f.item_id FROM file f JOIN media_info m ON m.file_id = f.id
    JOIN track t ON t.item_id = f.item_id
    WHERE m.probe_json IS NOT NULL
      AND json_valid(m.probe_json)
      AND TRIM(COALESCE(json_extract(m.probe_json, '$.tags.lyrics'), '')) <> '';
