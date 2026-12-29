-- 0046 (interlace, rotation, anamorphic): three facts of a video stream that the header read
-- finds and the playback and the DTO use: ffprobe's `field_order` (`progressive`, `tt`, `bb`,
-- `tb`, `bt`), the display-matrix `rotation` in degrees (a phone clip) and the `sample_aspect_ratio`
-- as `n:d`. In a side table keyed like `media_stream`, not columns (SQLite has no ADD COLUMN IF
-- NOT EXISTS, and migrations must be able to run again). A stream without a row has none of the
-- three known: files probed before this migration are read again when the scan next probes them.
CREATE TABLE IF NOT EXISTS media_stream_video (
    file_id BLOB NOT NULL REFERENCES file(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    field_order TEXT,
    rotation INTEGER,
    sar TEXT,
    PRIMARY KEY (file_id, idx)
) STRICT;
