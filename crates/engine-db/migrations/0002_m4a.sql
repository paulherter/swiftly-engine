-- M4a: PIN login marker on devices and the play statistics table.
ALTER TABLE device ADD COLUMN pin_login INT NOT NULL DEFAULT 0;
CREATE TABLE play_event (
    id BLOB PRIMARY KEY, user_id BLOB NOT NULL, item_id BLOB NOT NULL, kind TEXT NOT NULL, position_ms INT NOT NULL,
    method TEXT NOT NULL, client TEXT NOT NULL, device_name TEXT NOT NULL, at INT NOT NULL
) STRICT;
CREATE INDEX play_event_at ON play_event(at);
