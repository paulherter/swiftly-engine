-- 0070 (Music): what people did with a song, an album or an artist stays with it when a scan files the song elsewhere.
-- song_move: albums and artists that songs went from and to in a scan that is not over yet; its end hands over hearts,
-- ratings, plays, follows and collections (`songs_have_moved`). scan_mark: the newest entry when that scan began, which
-- tells the albums and artists it made. Both are empty between scans.
CREATE TABLE IF NOT EXISTS song_move (
    library_id BLOB NOT NULL REFERENCES library(id) ON DELETE CASCADE,
    old_id BLOB NOT NULL,
    new_id BLOB NOT NULL,
    PRIMARY KEY (library_id, old_id, new_id)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS scan_mark (
    library_id BLOB PRIMARY KEY REFERENCES library(id) ON DELETE CASCADE,
    item_row INT NOT NULL
) STRICT, WITHOUT ROWID;
-- A song that moves takes its places in playlists and its history along.
CREATE INDEX IF NOT EXISTS playlist_entry_item ON playlist_entry(item_id);
CREATE INDEX IF NOT EXISTS play_event_item ON play_event(item_id);

-- Two artists written differently in two folders ("LISA", "LiSA") are two, also without MusicBrainz ids. The next scan
-- reads every folder of a music library once more (fingerprint 1, what `READ_BY_OLDER_RULES` is; the stored tags are
-- used, no file is opened) and parts who was one by mistake. What the lookup could not say about an artist who was two
-- is asked anew. Nothing is deleted here but those answers. Re-runnable.
UPDATE dir SET fingerprint = 1
WHERE fingerprint <> 0 AND library_id IN (SELECT id FROM library WHERE kind = 'music');

DELETE FROM setting WHERE key LIKE 'mb.artist.%' AND json_extract(value, '$.miss_at') IS NOT NULL;
