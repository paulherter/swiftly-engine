-- 0020 (SCAN-2): where a special (season 0) airs. `episode.airs_before_season` and
-- `airs_before_episode` exist since 0001 but were never written; the "airs after season" half
-- lives in a side table so the script can run again (SQLite has no ADD COLUMN IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS episode_airs_after (
    item_id BLOB PRIMARY KEY REFERENCES episode(item_id) ON DELETE CASCADE,
    season INT NOT NULL
) STRICT;
