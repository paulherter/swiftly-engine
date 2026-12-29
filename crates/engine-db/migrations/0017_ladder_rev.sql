-- 0017: revision of the ladder recipe per optimized version, in a side table so the script can run
-- again (SQLite has no ADD COLUMN IF NOT EXISTS). A version without a row here was made before the
-- column existed (720p at 3 Mbit) and counts as revision 0 = outdated: the night job makes it again.
CREATE TABLE IF NOT EXISTS optimized_rev (
    file_id BLOB NOT NULL PRIMARY KEY,
    rev INTEGER NOT NULL
) STRICT;
