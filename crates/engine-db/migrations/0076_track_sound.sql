-- 0076 (songs that sound alike): what a song sounds like, as 42 numbers (f32, little endian) made in
-- the background from short pieces of the file (`engine_domain::soundprint`). `sound` NULL = it
-- could not be described (tried again after a week); another `version` = described again.
CREATE TABLE IF NOT EXISTS track_sound (
    file_id BLOB PRIMARY KEY REFERENCES file(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    sound BLOB,
    measured_at INTEGER NOT NULL
) STRICT;
