-- 0027 (anime): episodes scanned with an absolute number only (`Show - 105`). The row exists while
-- the episode's season/episode are a stand-in (`mapped` = 0) and after the metadata job mapped
-- them (`mapped` = 1); a rescan keeps a mapped place. A file named with S/E has no row.
CREATE TABLE IF NOT EXISTS episode_abs (
    item_id BLOB PRIMARY KEY REFERENCES episode(item_id) ON DELETE CASCADE,
    mapped INT NOT NULL DEFAULT 0
) STRICT;
