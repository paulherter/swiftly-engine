-- 0012 (IMP-4): invite links. One live link per person; only the hash of the secret is kept.
-- A person with an invite row and no claimed row has never signed up: pickers hide them.
CREATE TABLE IF NOT EXISTS invite (
    id BLOB PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INT NOT NULL,
    expires_at INT NOT NULL,
    claimed_at INT
) STRICT;
CREATE INDEX IF NOT EXISTS invite_user ON invite(user_id);
