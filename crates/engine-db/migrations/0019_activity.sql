-- 0019 (OPS-2): the activity log. The table `activity` has existed since 0001 and was never written
-- (`text` is the line's name, `rowid` is the number Jellyfin's `Id` shows). The longer second line
-- lives in a side table so the script can run again (SQLite has no ADD COLUMN IF NOT EXISTS), plus
-- a time index. Lines are kept 90 days; the hourly sweep deletes older ones from both tables.
CREATE TABLE IF NOT EXISTS activity_overview (
    activity_id BLOB NOT NULL PRIMARY KEY,
    overview TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS activity_at ON activity(at);
