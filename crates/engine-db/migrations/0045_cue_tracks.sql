-- 0045 (cue sheets): a track that is a slice of one album file (a FLAC/APE/WAV with a `.cue`).
-- The file row keeps its one owner (`file.item_id`, the first track); every track of the sheet,
-- the first included, has a row here that names the file and the slice. In a side table, not a
-- column (SQLite has no ADD COLUMN IF NOT EXISTS, and migrations must be able to run again).
-- `duration_ms` is NULL when the file's length was not known at the scan (the last track then
-- runs to the end of the file). Additive; rows are written by the scan.
CREATE TABLE IF NOT EXISTS cue_track (
    item_id BLOB NOT NULL PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    file_id BLOB NOT NULL REFERENCES file(id) ON DELETE CASCADE,
    offset_ms INTEGER NOT NULL,
    duration_ms INTEGER
) STRICT;
CREATE INDEX IF NOT EXISTS cue_track_file ON cue_track(file_id);
