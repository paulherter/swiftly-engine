-- 0032 (notices, PUSH-PLAN N1): the inbox "Mitteilungen". One row per person and event; texts are
-- keys plus JSON arguments, never prose. `id` only grows (AUTOINCREMENT, never reused): it is the
-- `after=` cursor of the list and of the notice stream. Rows older than 90 days are deleted by the
-- daily clean-up. Additive and re-runnable.
CREATE TABLE IF NOT EXISTS notice (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    item_id BLOB,
    request_id BLOB,
    issue_id BLOB,
    title_key TEXT NOT NULL,
    args TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    read_at INTEGER
) STRICT;
CREATE INDEX IF NOT EXISTS notice_user ON notice(user_id, id);
CREATE INDEX IF NOT EXISTS notice_created ON notice(created_at);
-- A state of a request is announced once to a person.
CREATE UNIQUE INDEX IF NOT EXISTS notice_request_once
    ON notice(user_id, event, request_id) WHERE request_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS notice_pref (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    inbox INTEGER NOT NULL,
    alert INTEGER NOT NULL,
    PRIMARY KEY (user_id, event)
) STRICT, WITHOUT ROWID;

-- An app installation that listens to the notice stream; only the hash of its token is kept.
CREATE TABLE IF NOT EXISTS notice_device (
    id BLOB NOT NULL PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    platform TEXT NOT NULL,
    app TEXT NOT NULL,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS notice_device_user ON notice_device(user_id);
