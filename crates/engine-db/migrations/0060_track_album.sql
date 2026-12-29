-- 0060 (Music): the tracks of an album by the column that names it. Deleting an item asks for them, and so
-- does SQLite itself for the foreign key. Additive and re-runnable (IF NOT EXISTS).
CREATE INDEX IF NOT EXISTS track_album ON track(album_id);
