-- 0049 (similar music): which artists sit near each other and which tracks get played together.
-- Both are derived tables, rebuilt in the night from the library and the play log (a rebuild
-- replaces the 'local' rows; other sources, e.g. an optional enricher, write their own rows).
-- artist_affinity: w 0..1, the top neighbours per artist. track_colisten: pairs played within
-- 30 minutes of each other by one person, n >= 3, stored in both directions.
CREATE TABLE IF NOT EXISTS artist_affinity (
    a BLOB NOT NULL,
    b BLOB NOT NULL,
    w REAL NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (a, b, source)
) STRICT;
CREATE TABLE IF NOT EXISTS track_colisten (
    a BLOB NOT NULL,
    b BLOB NOT NULL,
    n INTEGER NOT NULL,
    PRIMARY KEY (a, b)
) STRICT;
-- The recent-plays and early-skip lookups read one person's newest events.
CREATE INDEX IF NOT EXISTS play_event_user_at ON play_event(user_id, at);
-- The radio pool stamp (newest track rev, track count) is read from the index alone.
CREATE INDEX IF NOT EXISTS item_kind_rev ON item(kind, rev);
