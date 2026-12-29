-- 0054 (moved accounts are closed): until now a person who came from another server without a password was
-- open to everybody at home, administrators too. They wait for a first password now (`User::password_missing`),
-- their sign-ins and app passwords end, and the administrators are told who needs an invite link.
-- An account the import made has the mark in `config`, or, where an app wrote its own configuration over it,
-- the id it had there since the moment it exists. One the administrator made here on purpose has neither: the
-- import only adds the old id to it later.
-- The same for somebody who has an open invite link and no password: the link is the way in. A link that ran
-- out proves nothing (the password may have been taken away on purpose later), such an account stays as it is.
CREATE TEMP TABLE closing AS
    SELECT id, name, moved, linked FROM (
        SELECT id, name,
               config ->> '$.imported_from' IS NOT NULL
               OR EXISTS (SELECT 1 FROM user_alias a WHERE a.user_id = user.id AND a.created_at = user.created_at) AS moved,
               EXISTS (SELECT 1 FROM invite i WHERE i.user_id = user.id AND i.claimed_at IS NULL
                       AND i.expires_at > unixepoch() * 1000) AS linked
        FROM user WHERE password_hash IS NULL AND auth_provider = 'local')
    WHERE moved OR linked;
UPDATE user SET auth_provider = (SELECT iif(moved, 'moved', 'invited') FROM closing c WHERE c.id = user.id)
    WHERE id IN (SELECT id FROM closing);
DELETE FROM device WHERE user_id IN (SELECT id FROM closing);
UPDATE setting SET value =
        (SELECT json_group_array(json(value)) FROM json_each(setting.value)
         WHERE replace(lower(value ->> '$.user'), '-', '') NOT IN (SELECT lower(hex(id)) FROM closing))
    WHERE key = 'subsonic.app_passwords' AND json_type(value) = 'array' AND EXISTS (SELECT 1 FROM closing);
-- Told are the names of those who have no link yet.
-- Numbered like every notice: the time in milliseconds, or the one after the last.
INSERT INTO notice(id, user_id, event, title_key, args, created_at)
    SELECT max(CAST(unixepoch('subsec') * 1000 AS INTEGER),
               (SELECT coalesce(max(seq), 0) + 1 FROM sqlite_sequence WHERE name = 'notice'))
               + row_number() OVER (ORDER BY id) - 1,
           id, 'password_needed', 'notice.password_needed',
           (SELECT json_object('count', count(*), 'names', group_concat(name, ', '))
            FROM (SELECT name FROM closing WHERE NOT linked ORDER BY name)),
           CAST(unixepoch('subsec') * 1000 AS INTEGER)
    FROM user WHERE policy ->> '$.is_administrator' AND EXISTS (SELECT 1 FROM closing WHERE NOT linked);
DROP TABLE closing;
