-- 0015 (LIVE-1): Live TV. Tuners are M3U playlists, guide sources are XMLTV files. Rows carry a
-- content hash so a re-fetch writes only what changed. Nothing here is touched by library scans.
CREATE TABLE IF NOT EXISTS live_tuner (
    id BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    allow_private INT NOT NULL DEFAULT 0,
    refresh_minutes INT NOT NULL DEFAULT 720,
    last_ok INT,
    last_error TEXT
) STRICT;
CREATE TABLE IF NOT EXISTS live_guide (
    id BLOB PRIMARY KEY,
    name TEXT NOT NULL,
    source TEXT NOT NULL,
    refresh_minutes INT NOT NULL DEFAULT 360,
    last_ok INT,
    last_error TEXT
) STRICT;
CREATE TABLE IF NOT EXISTS live_channel (
    id BLOB PRIMARY KEY,
    tuner_id BLOB NOT NULL REFERENCES live_tuner(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    number TEXT,
    sort_number REAL NOT NULL,
    name TEXT NOT NULL,
    logo TEXT,
    grp TEXT,
    url TEXT NOT NULL,
    xmltv_id TEXT,
    guide_link TEXT,
    hash TEXT NOT NULL,
    UNIQUE (tuner_id, key)
) STRICT;
CREATE INDEX IF NOT EXISTS live_channel_order ON live_channel(sort_number, name);
CREATE TABLE IF NOT EXISTS live_program (
    id BLOB PRIMARY KEY,
    source_id BLOB NOT NULL REFERENCES live_guide(id) ON DELETE CASCADE,
    xml_channel TEXT NOT NULL,
    start_ms INT NOT NULL,
    end_ms INT NOT NULL,
    title TEXT NOT NULL,
    subtitle TEXT,
    overview TEXT,
    categories TEXT NOT NULL,
    icon TEXT,
    season INT,
    episode INT,
    is_new INT NOT NULL,
    is_repeat INT NOT NULL,
    hash TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS live_program_channel ON live_program(xml_channel, start_ms);
CREATE INDEX IF NOT EXISTS live_program_source ON live_program(source_id);
CREATE TABLE IF NOT EXISTS live_guide_channel (
    source_id BLOB NOT NULL REFERENCES live_guide(id) ON DELETE CASCADE,
    xml_id TEXT NOT NULL,
    names TEXT NOT NULL,
    icon TEXT,
    PRIMARY KEY (source_id, xml_id)
) STRICT;
