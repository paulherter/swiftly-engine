-- 0066: the hours of a person follow the zone of the server, or of the browser they are set in. They
-- were always read as Berlin time before: a server that has such hours keeps that until an
-- administrator picks another zone. Re-runnable.
INSERT OR IGNORE INTO setting(key, value, updated_at)
SELECT 'server.time_zone', '"Europe/Berlin"', CAST(strftime('%s', 'now') AS INTEGER) * 1000
WHERE EXISTS (SELECT 1 FROM user WHERE json_valid(policy) AND json_array_length(policy, '$.access_schedules') > 0);
