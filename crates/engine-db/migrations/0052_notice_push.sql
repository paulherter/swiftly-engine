-- 0052 (notices on the phone): an app installation gets its language, the sign-in it belongs to
-- (signing out, a revoked device, a new password or a deleted account remove it), the handle and
-- key it asked its pushes to be sent with, and the last notice it says it has. `notice_push` is the
-- small queue of the relay client: one row per notice and phone until it is delivered, read, given
-- up or a day old. The envelope is encrypted for the phone. No Apple token is ever stored.
-- Rows from before belong to no sign-in, so nothing would ever end them; no app used them yet.
DELETE FROM notice_device;
ALTER TABLE notice_device ADD COLUMN lang TEXT;
ALTER TABLE notice_device ADD COLUMN session_id BLOB REFERENCES device(id) ON DELETE CASCADE;
ALTER TABLE notice_device ADD COLUMN push_handle TEXT;
ALTER TABLE notice_device ADD COLUMN push_key TEXT;
ALTER TABLE notice_device ADD COLUMN push_set_at INTEGER;
-- The relay asked to leave this phone alone until then (Unix ms).
ALTER TABLE notice_device ADD COLUMN push_hold_until INTEGER;
ALTER TABLE notice_device ADD COLUMN delivered_upto INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notice_device ADD COLUMN delivered_at INTEGER;
CREATE INDEX IF NOT EXISTS notice_device_session ON notice_device(session_id);
CREATE TABLE IF NOT EXISTS notice_push (
    notice_id INTEGER NOT NULL REFERENCES notice(id) ON DELETE CASCADE,
    device_id BLOB NOT NULL REFERENCES notice_device(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    next_at INTEGER NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 0,
    envelope TEXT,
    PRIMARY KEY (notice_id, device_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS notice_push_next ON notice_push(next_at);
CREATE INDEX IF NOT EXISTS notice_push_device ON notice_push(device_id);
-- Hidden from the person when their app read past it; it still comes when its title opens.
CREATE TABLE IF NOT EXISTS notice_withheld (
    device_id BLOB NOT NULL REFERENCES notice_device(id) ON DELETE CASCADE,
    notice_id INTEGER NOT NULL REFERENCES notice(id) ON DELETE CASCADE,
    PRIMARY KEY (device_id, notice_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS notice_withheld_notice ON notice_withheld(notice_id);
