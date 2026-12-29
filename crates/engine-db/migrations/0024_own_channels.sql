-- 0024 (LIVE-6): own channels made from the library. A channel is rules plus a deterministic
-- schedule; the schedule is stored three days ahead and extended by the server. `state` carries
-- what the next extension needs (cursors, last air times), so a restart never rewinds a series.
CREATE TABLE IF NOT EXISTS own_channel (
    id BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    number TEXT,
    sort_number REAL NOT NULL,
    rules TEXT NOT NULL,
    seed INT NOT NULL,
    zone TEXT NOT NULL,
    enabled INT NOT NULL DEFAULT 1,
    created_at INT NOT NULL,
    updated_at INT NOT NULL,
    horizon_end INT,
    state TEXT NOT NULL DEFAULT '{}'
) STRICT;
CREATE TABLE IF NOT EXISTS own_schedule (
    channel_id BLOB NOT NULL REFERENCES own_channel(id) ON DELETE CASCADE,
    start_ms INT NOT NULL,
    end_ms INT NOT NULL,
    kind TEXT NOT NULL,
    item_id BLOB,
    title TEXT NOT NULL,
    subtitle TEXT,
    season INT,
    episode INT,
    rule INT NOT NULL,
    program_id BLOB NOT NULL,
    PRIMARY KEY (channel_id, start_ms)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS own_schedule_program ON own_schedule(program_id);
