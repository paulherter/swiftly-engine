-- 0063: people ask an administrator to delete a title. One open entry per title with everybody who
-- asked. `item_id` has no foreign key: the entry outlives the title it was about. An account that is
-- deleted takes its wish along, and an open entry nobody is behind any more is withdrawn. Re-runnable.
CREATE TABLE IF NOT EXISTS delete_ask (
    id BLOB NOT NULL PRIMARY KEY,
    item_id BLOB NOT NULL,
    media_kind TEXT NOT NULL,
    tmdb_id INTEGER,
    title TEXT NOT NULL,
    year INTEGER,
    state TEXT NOT NULL DEFAULT 'open',
    answer TEXT,
    decided_by BLOB,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX IF NOT EXISTS delete_ask_open ON delete_ask(item_id) WHERE state = 'open';
CREATE INDEX IF NOT EXISTS delete_ask_item ON delete_ask(item_id, created_at);
CREATE INDEX IF NOT EXISTS delete_ask_created ON delete_ask(created_at);

CREATE TABLE IF NOT EXISTS delete_ask_person (
    ask_id BLOB NOT NULL REFERENCES delete_ask(id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    -- The copy they asked at: a title can be in several libraries, and not everybody may open each.
    item_id BLOB NOT NULL,
    seasons TEXT NOT NULL DEFAULT '[]',
    reason TEXT,
    at INTEGER NOT NULL,
    PRIMARY KEY (ask_id, user_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS delete_ask_person_user ON delete_ask_person(user_id);

DROP TRIGGER IF EXISTS delete_ask_nobody_left;
CREATE TRIGGER delete_ask_nobody_left AFTER DELETE ON delete_ask_person
BEGIN
    UPDATE delete_ask SET state = 'withdrawn' WHERE id = OLD.ask_id AND state = 'open'
        AND NOT EXISTS (SELECT 1 FROM delete_ask_person WHERE ask_id = OLD.ask_id);
END;
