-- 0041 (music tag edit, D7): the artist an administrator set on one track by hand. A side table
-- (no ADD COLUMN IF NOT EXISTS in SQLite), so the script is re-runnable. The file is never
-- written; the item's `locked_fields` names `track_artist` so a rescan keeps the value. Additive.
CREATE TABLE IF NOT EXISTS track_edit (
    item_id BLOB PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    artist TEXT NOT NULL
) STRICT;
