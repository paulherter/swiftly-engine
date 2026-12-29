-- 0058 (age limits): the age rating of a title of the outside catalogue (TMDB), kept when the server
-- reads it anyway. The lists of requests, watchlist titles and notices leave out what is above a
-- person's limit without asking TMDB. Additive and re-runnable (IF NOT EXISTS).
CREATE TABLE IF NOT EXISTS title_rating (
    media_kind TEXT NOT NULL,
    tmdb_id INTEGER NOT NULL,
    rating TEXT NOT NULL,
    PRIMARY KEY (media_kind, tmdb_id)
) STRICT, WITHOUT ROWID;
