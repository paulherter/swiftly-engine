-- 0043 (kind chosen): whether a person chose the library's type (wizard step 2) instead of the
-- boot sniffer guessing it. Until now a comma list of library ids in setting `library.kind_chosen`,
-- which hit the 1024-byte cap of a setting at about 32 libraries (the wizard answered 400 after the
-- libraries were already made) and kept the ids of deleted libraries. The flag is now a row in a
-- side table that goes with the library (SQLite has no ADD COLUMN IF NOT EXISTS, and migrations
-- must be able to run again). Existing choices move over, then the setting is removed.
CREATE TABLE IF NOT EXISTS library_kind_chosen (
    library_id BLOB NOT NULL PRIMARY KEY REFERENCES library(id) ON DELETE CASCADE
) STRICT;
INSERT OR IGNORE INTO library_kind_chosen(library_id)
    SELECT id FROM library WHERE EXISTS (
        SELECT 1 FROM setting
        WHERE key = 'library.kind_chosen' AND instr(lower(value), lower(hex(library.id))) > 0
    );
DELETE FROM setting WHERE key = 'library.kind_chosen';
