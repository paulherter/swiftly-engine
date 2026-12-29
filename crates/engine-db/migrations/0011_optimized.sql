-- 0011: optimized versions (OPT-1). One row per source file that has a pre-made HLS ladder in
-- `<cache>/optimized/<file_id>/`. The files are the truth for playback; the row is the catalog
-- the admin page lists and the eviction walks (oldest `last_used_at` first). A row of state
-- `failed` keeps the job from being tried again until the source file changes.
CREATE TABLE IF NOT EXISTS optimized_version (
    file_id BLOB NOT NULL PRIMARY KEY,
    item_id BLOB NOT NULL,
    state TEXT NOT NULL,
    levels TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    src_size INTEGER NOT NULL,
    src_mtime_ns INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    error TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS optimized_version_used ON optimized_version(last_used_at);
