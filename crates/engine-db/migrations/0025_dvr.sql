-- 0025 (LIVE-8): recordings (DVR). A timer is one planned recording; its `state` is one of
-- scheduled | recording | done | failed | cancelled, `reason` is set for failed only. A series timer
-- is a rule that makes timers from the guide. Free-space and folder settings live in dvr_setting.
CREATE TABLE IF NOT EXISTS dvr_series (
    id BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    channel_id BLOB,
    any_channel INT NOT NULL DEFAULT 0,
    new_only INT NOT NULL DEFAULT 1,
    keep_n INT NOT NULL DEFAULT 0,
    pad_before_s INT NOT NULL DEFAULT 0,
    pad_after_s INT NOT NULL DEFAULT 0,
    days TEXT NOT NULL DEFAULT '',
    any_time INT NOT NULL DEFAULT 1,
    time_of_day_s INT,
    keep_until TEXT NOT NULL DEFAULT 'UntilDeleted',
    keep_date INT,
    priority INT NOT NULL DEFAULT 0,
    enabled INT NOT NULL DEFAULT 1,
    created_at INT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS dvr_timer (
    id BLOB PRIMARY KEY,
    series_id BLOB REFERENCES dvr_series(id) ON DELETE SET NULL,
    channel_id BLOB NOT NULL,
    program_id BLOB,
    name TEXT NOT NULL,
    subtitle TEXT,
    overview TEXT,
    season INT,
    episode INT,
    start_ms INT NOT NULL,
    end_ms INT NOT NULL,
    pad_before_s INT NOT NULL DEFAULT 0,
    pad_after_s INT NOT NULL DEFAULT 0,
    state TEXT NOT NULL,
    reason TEXT,
    keep_until TEXT NOT NULL DEFAULT 'UntilDeleted',
    keep_date INT,
    priority INT NOT NULL DEFAULT 0,
    path TEXT,
    bytes INT NOT NULL DEFAULT 0,
    retries INT NOT NULL DEFAULT 0,
    created_at INT NOT NULL,
    started_at INT,
    finished_at INT
) STRICT;
CREATE INDEX IF NOT EXISTS dvr_timer_state ON dvr_timer(state, start_ms);
CREATE INDEX IF NOT EXISTS dvr_timer_program ON dvr_timer(program_id);
CREATE INDEX IF NOT EXISTS dvr_timer_series ON dvr_timer(series_id);
CREATE TABLE IF NOT EXISTS dvr_setting (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;
