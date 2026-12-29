-- 0048 (loudness night job): the integrated loudness (LUFS) of a track file that the optional
-- night job measured with ffmpeg's ebur128. Only for files whose tags carry no ReplayGain; the
-- DTOs turn it into the same track gain (dB to -18 LUFS). `lufs` NULL = the measurement failed
-- (tried again after a week). A side table, so a scan never touches it.
CREATE TABLE IF NOT EXISTS track_loudness (
    file_id BLOB PRIMARY KEY REFERENCES file(id) ON DELETE CASCADE,
    lufs REAL,
    measured_at INTEGER NOT NULL
) STRICT;
