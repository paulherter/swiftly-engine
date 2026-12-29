-- 0051 (follow an artist): who follows which library artist, so a scan that adds an album by a
-- followed artist can tell that person. The artist is an item id; a person's follows go with the
-- person. Additive and re-runnable.
CREATE TABLE IF NOT EXISTS artist_follow (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    artist_id BLOB NOT NULL,
    created_at INT NOT NULL,
    PRIMARY KEY (user_id, artist_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS artist_follow_artist ON artist_follow(artist_id);
