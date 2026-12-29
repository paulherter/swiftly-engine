-- 0059 (Live TV): channels their playlist left out. They keep their row, and with it the id that
-- favourites hang on, for thirty days, but no list shows them. `ms` is the time lived through since,
-- `seen` when it was last counted (Unix ms). Additive and re-runnable (IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS live_channel_gone (
    channel_id BLOB PRIMARY KEY REFERENCES live_channel(id) ON DELETE CASCADE,
    ms INT NOT NULL DEFAULT 0,
    seen INT
) STRICT;
