-- 0023 (LIVE-4): built-in channel presets, ordered guide sources, channel health. Side tables, so
-- the script can run again (SQLite has no ADD COLUMN IF NOT EXISTS; see 0020).
-- A preset tuner has source 'preset:<id>' (its playlist lives in the binary). A guide with
-- fallback_of stands in for that primary guide; the chain is tried by position.
-- The state of a checked channel lives in 0022's live_channel_health; a channel is never removed because of it.
CREATE TABLE IF NOT EXISTS live_preset_tuner (
    tuner_id BLOB PRIMARY KEY REFERENCES live_tuner(id) ON DELETE CASCADE,
    preset TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS live_guide_chain (
    guide_id BLOB PRIMARY KEY REFERENCES live_guide(id) ON DELETE CASCADE,
    preset TEXT,
    fallback_of BLOB REFERENCES live_guide(id) ON DELETE CASCADE,
    position INT NOT NULL DEFAULT 0,
    min_channels INT NOT NULL DEFAULT 1
) STRICT;
CREATE INDEX IF NOT EXISTS live_guide_chain_primary ON live_guide_chain(fallback_of);
-- What the preset check knows besides main's live_channel_health (dead/geo, 0022): the channel is
-- Germany-only by the preset's facts, and when it was last checked (also when it was healthy).
CREATE TABLE IF NOT EXISTS live_preset_channel (
    channel_id BLOB PRIMARY KEY REFERENCES live_channel(id) ON DELETE CASCADE,
    geo_de INT NOT NULL DEFAULT 0,
    checked_at INT
) STRICT;
