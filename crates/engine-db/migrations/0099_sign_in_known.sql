-- 0099: devices ('device') and addresses ('address') a person signed in from with the right password, newest use in `at`.
-- They keep their own small number of tries while sign-ins for that name are held back. Nothing opens with it.
CREATE TABLE IF NOT EXISTS sign_in_known (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    value TEXT NOT NULL,
    at INT NOT NULL,
    PRIMARY KEY (user_id, kind, value)
) STRICT, WITHOUT ROWID;
INSERT OR IGNORE INTO sign_in_known(user_id, kind, value, at)
SELECT user_id, 'device', device_id, last_seen_at FROM device WHERE pin_login = 0 AND device_id <> '';
