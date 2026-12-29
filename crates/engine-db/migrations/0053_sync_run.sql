-- 0053 (sync after an older database came back): one row per start, with the generation of the sync
-- positions given out since and the `seq` at that moment. A position is good when its generation is here
-- and its `seq` is not past the start after it. A database that comes back from a copy knows neither the
-- later starts nor what was written after the copy, so an app that is ahead loads everything again.
CREATE TABLE IF NOT EXISTS sync_run (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    generation BLOB NOT NULL UNIQUE,
    from_seq INTEGER NOT NULL
) STRICT;
-- Positions from before this table stay good.
INSERT INTO sync_run(generation, from_seq)
    SELECT generation, 0 FROM sync_state WHERE NOT EXISTS (SELECT 1 FROM sync_run);
