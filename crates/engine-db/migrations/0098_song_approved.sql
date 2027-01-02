-- 0098: a yes to the songs of a playlist belongs to each of them, so what is added later waits for its own. What runs today
-- was approved as it is.
ALTER TABLE playlist_import_song ADD COLUMN approved INT NOT NULL DEFAULT 0;
UPDATE playlist_import_song SET approved = 1 WHERE asked = 1 AND state <> 'missing'
  AND (state <> 'waiting' OR import_id IN (SELECT id FROM playlist_import WHERE group_state = 'running'));
