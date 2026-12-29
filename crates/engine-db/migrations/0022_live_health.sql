-- 0022 (LIVE-3): what is known about a channel's stream. One row per channel that was checked;
-- no row = not known. `state` is `dead` (the stream did not answer) or `geo` (only in one country).
-- Favourites need no table: they stay in user data under `live:<channel id>`, which
-- already carries one row per person and channel. Channel groups and duplicates are derived on
-- read from `live_channel.grp`, the guide id and the name, so nothing else is stored here.
CREATE TABLE IF NOT EXISTS live_channel_health (
    channel_id BLOB PRIMARY KEY REFERENCES live_channel(id) ON DELETE CASCADE,
    state TEXT NOT NULL CHECK (state IN ('dead', 'geo')),
    checked_at INT NOT NULL
) STRICT;
