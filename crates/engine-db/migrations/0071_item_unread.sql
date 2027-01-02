-- 0071: titles whose NFO file (nfo = 1) or age rating (rating = 1) was not looked up yet, and why it
-- could not be. A new title is among them from its first moment, and every title from before this
-- table. Re-runnable.
CREATE TABLE IF NOT EXISTS item_unread (
    item_id BLOB NOT NULL PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    nfo INT NOT NULL DEFAULT 1,
    rating INT NOT NULL DEFAULT 1,
    why TEXT
) STRICT, WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS item_unread_new AFTER INSERT ON item
WHEN new.kind IN ('movie', 'series', 'season', 'episode', 'album', 'artist')
BEGIN
    INSERT OR IGNORE INTO item_unread(item_id) VALUES (new.id);
END;
INSERT OR IGNORE INTO item_unread(item_id, rating)
SELECT id, metadata_at IS NULL FROM item
WHERE kind IN ('movie', 'series', 'season', 'episode', 'album', 'artist');
