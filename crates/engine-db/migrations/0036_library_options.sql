-- 0036 (library options): the per-library switches of the library sheet as one JSON text in a side
-- table (SQLite has no ADD COLUMN IF NOT EXISTS, and migrations must be able to run again). No row
-- means "all defaults" (read NFO on, write NFO off, chapter pictures, trickplay, intro detection and
-- watching on), so nothing has to be configured. Additive.
CREATE TABLE IF NOT EXISTS library_option (
    library_id BLOB NOT NULL PRIMARY KEY REFERENCES library(id) ON DELETE CASCADE,
    options TEXT NOT NULL
) STRICT;
