-- 0030 (issues, notifications): "Problem melden" issues with comments (R8) and the owner of a
-- per-user notification target (R9). Additive and re-runnable (IF NOT EXISTS, rights rows only
-- OR a bit in). `issue_type` and `status` carry Seerr's numbers (1..4, 1..2).
CREATE TABLE IF NOT EXISTS issue (
    id BLOB NOT NULL PRIMARY KEY,
    user_id BLOB NOT NULL,
    media_kind TEXT NOT NULL,
    tmdb_id INTEGER NOT NULL,
    title TEXT NOT NULL,
    poster TEXT,
    issue_type INTEGER NOT NULL,
    status INTEGER NOT NULL DEFAULT 1,
    season INTEGER NOT NULL DEFAULT 0,
    episode INTEGER NOT NULL DEFAULT 0,
    modified_by BLOB,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS issue_user ON issue(user_id, created_at);
CREATE INDEX IF NOT EXISTS issue_status ON issue(status, created_at);
CREATE TABLE IF NOT EXISTS issue_comment (
    id BLOB NOT NULL PRIMARY KEY,
    issue_id BLOB NOT NULL REFERENCES issue(id) ON DELETE CASCADE,
    user_id BLOB NOT NULL,
    message TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS issue_comment_issue ON issue_comment(issue_id, created_at);

-- A target with an owner row is that user's own target; without one it is an admin's.
CREATE TABLE IF NOT EXISTS notify_target_owner (
    target_id BLOB NOT NULL PRIMARY KEY REFERENCES notify_target(id) ON DELETE CASCADE,
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE
) STRICT;
CREATE INDEX IF NOT EXISTS notify_target_owner_user ON notify_target_owner(user_id);
-- A deleted user's targets go too (the owner row alone would turn them into server targets).
CREATE TRIGGER IF NOT EXISTS notify_owner_user_gone BEFORE DELETE ON user
BEGIN
    DELETE FROM notify_target WHERE id IN (SELECT target_id FROM notify_target_owner WHERE user_id = OLD.id);
END;

-- Everybody who may request may also report a problem (CREATE_ISSUES = 4194304).
UPDATE setting
SET value = json_set(value, '$.perm', json_extract(value, '$.perm') | 4194304)
WHERE (key = 'requests.rights.default' OR key LIKE 'requests.rights.%')
  AND json_valid(value)
  AND json_type(value) = 'object'
  AND json_type(value, '$.perm') = 'integer'
  AND (json_extract(value, '$.perm') & 32) != 0;
