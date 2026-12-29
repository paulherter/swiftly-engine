-- 0042 (books, A3.1): what a book or audiobook has beyond the item row, in a side table (SQLite
-- has no ADD COLUMN IF NOT EXISTS, and migrations must be able to run again). One row per item of
-- kind `book` or `audio_book`; the scanner fills author, narrator, series and the ids it finds in
-- names and sidecar files, the metadata job fills the rest. Progress needs no table: it is the
-- existing `user_item_data`. Additive.
CREATE TABLE IF NOT EXISTS book_meta (
    item_id BLOB PRIMARY KEY REFERENCES item(id) ON DELETE CASCADE,
    author TEXT,
    narrator TEXT,
    series TEXT,
    series_no REAL,
    isbn TEXT,
    asin TEXT,
    language TEXT,
    publisher TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS book_meta_isbn ON book_meta(isbn) WHERE isbn IS NOT NULL;
CREATE INDEX IF NOT EXISTS book_meta_asin ON book_meta(asin) WHERE asin IS NOT NULL;
