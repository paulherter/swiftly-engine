-- 0009: old user ids kept as aliases. A user imported from another media server keeps the id they had
-- there (Jellyfin GUID), so apps and Seerr that stored it keep working. One alias names one user;
-- the engine id of a user always wins over an alias. The row with the smallest rowid of a user is
-- the one shown to clients as the user's public id.
CREATE TABLE IF NOT EXISTS user_alias (
    alias BLOB NOT NULL PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS user_alias_user ON user_alias(user_id);
