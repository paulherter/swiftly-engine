-- 0034: per Radarr/Sonarr server, what Seerr offers beyond profile, folder and tags (language
-- profile, anime profile/folder/tags, monitor new seasons, season folder) as one JSON of
-- `ArrExtras`. A side table, so the script is re-runnable (SQLite has no ADD COLUMN IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS arr_service_extra (
    service_id BLOB NOT NULL PRIMARY KEY,
    data TEXT NOT NULL
) STRICT, WITHOUT ROWID;
