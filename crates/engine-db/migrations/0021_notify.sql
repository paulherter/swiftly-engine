-- 0021 (HOOK-1): notification targets. `url_sealed` is the address (a secret) sealed with the
-- master key; `url_hint` is the masked form the admin API shows. `events` is a comma list of
-- event names. The last delivery result is kept for the admin page (never the address).
CREATE TABLE IF NOT EXISTS notify_target (
    id BLOB NOT NULL PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    url_sealed BLOB NOT NULL,
    url_hint TEXT NOT NULL,
    events TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    language TEXT NOT NULL DEFAULT 'en',
    poster_base TEXT,
    last_at INTEGER,
    last_ok INTEGER,
    last_message TEXT,
    created_at INTEGER NOT NULL
) STRICT;
