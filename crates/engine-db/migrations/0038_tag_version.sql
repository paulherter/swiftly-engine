-- 0038 (music tags): the version of the tag reading that wrote a file's `media_info.probe_json`.
-- Audio files without a row here, or with a lower number, are read again by the next normal scan
-- (embedded lyrics, track artist). A side table, so the script is re-runnable (SQLite has no
-- ADD COLUMN IF NOT EXISTS). Additive.
CREATE TABLE IF NOT EXISTS media_tag_version (
    file_id BLOB PRIMARY KEY REFERENCES file(id) ON DELETE CASCADE,
    ver INT NOT NULL
) STRICT;
