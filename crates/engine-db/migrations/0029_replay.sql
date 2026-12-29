-- Replay: the details of a play event (time actually watched, played to the end, the title at
-- that time) live beside the event and go with it (cascade). A table of its own, so this script
-- can run twice like every migration since 0008.
CREATE TABLE IF NOT EXISTS play_event_detail (
    event_id BLOB PRIMARY KEY REFERENCES play_event(id) ON DELETE CASCADE,
    watched_ms INT NOT NULL DEFAULT 0,
    completed INT NOT NULL DEFAULT 0,
    title TEXT NOT NULL DEFAULT ''
) STRICT;
