-- 0026 (LDAP sign-in): the id a person has in the outside directory (LDAP uid). Kept in a side
-- table so the script can run again (SQLite has no ADD COLUMN IF NOT EXISTS; see 0020).
-- `user.auth_provider` says which directory; the pair links the account, so a rename in the
-- directory keeps it.
CREATE TABLE IF NOT EXISTS user_external (
    user_id BLOB PRIMARY KEY REFERENCES user(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    external_id TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    UNIQUE (provider, external_id)
) STRICT;
