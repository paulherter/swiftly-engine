-- The date a file arrived on disk (creation time, mtime as fallback), in Unix ms. It becomes the
-- item's added_at, so "recently added" follows the files, not the scan order.
ALTER TABLE file ADD COLUMN created_ms INT;
-- One-time heal: every folder is read once more so existing rows get their file dates.
UPDATE dir SET fingerprint = 0;
