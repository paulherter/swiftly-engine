-- 0055: the search ignores accents ("gerausch" finds "Geräusch"), and a song is found by the guest
-- its artist tag names (`artist`: only when it is not just the album artist, so a search for an
-- artist does not list every song of theirs; a tag of several people always counts). One view says what a row of the index holds; the
-- triggers and the code read it. The index is built anew once; the script may run again.
DROP TRIGGER IF EXISTS item_fts_on_text;
DROP TRIGGER IF EXISTS item_fts_on_cast_add;
DROP TRIGGER IF EXISTS item_fts_on_cast_remove;
DROP TRIGGER IF EXISTS item_fts_on_tag_add;
DROP TRIGGER IF EXISTS item_fts_on_tag_change;
DROP TRIGGER IF EXISTS item_fts_on_artist_edit_add;
DROP TRIGGER IF EXISTS item_fts_on_artist_edit_change;
DROP TRIGGER IF EXISTS item_fts_on_artist_edit_remove;
DROP TRIGGER IF EXISTS item_fts_on_artist_name;
DROP VIEW IF EXISTS item_search;
DROP TABLE IF EXISTS item_fts;

CREATE VIRTUAL TABLE item_fts USING fts5(title, original_title, overview, people, artist, tokenize = 'trigram remove_diacritics 1');

CREATE VIEW item_search AS
SELECT i.rowid AS item_row, i.id AS item_id, i.title AS title,
    COALESCE(i.original_title, '') AS original_title,
    COALESCE(i.overview, '') AS overview,
    COALESCE((SELECT group_concat(p.name, ' ') FROM item_person ip JOIN person p ON p.id = ip.person_id WHERE ip.item_id = i.id), '') AS people,
    CASE WHEN i.kind <> 'track' THEN '' ELSE COALESCE((
        SELECT t.tag FROM (
            SELECT COALESCE(
                (SELECT te.artist FROM track_edit te WHERE te.item_id = i.id),
                (SELECT json_extract(m.probe_json, '$.artist') FROM file f JOIN media_info m ON m.file_id = f.id
                    WHERE f.item_id = i.id AND f.kind = 'audio' AND f.missing_since IS NULL AND json_valid(m.probe_json)
                    LIMIT 1)
            ) AS tag
        ) t
        WHERE t.tag COLLATE NOCASE <> COALESCE(
            (SELECT r.title FROM item al JOIN item r ON r.id = al.parent_id WHERE al.id = i.parent_id), '')
            OR t.tag LIKE '%;%' OR t.tag LIKE '% feat%' OR t.tag LIKE '%(feat%' OR t.tag LIKE '%[feat%'
            OR t.tag LIKE '% ft%' OR t.tag LIKE '%(ft%' OR t.tag LIKE '%[ft%'
    ), '') END AS artist
FROM item i;

CREATE TRIGGER item_fts_on_text AFTER UPDATE OF title, original_title, overview ON item
BEGIN
    DELETE FROM item_fts WHERE rowid = NEW.rowid;
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = NEW.id;
END;

CREATE TRIGGER item_fts_on_cast_add AFTER INSERT ON item_person
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = NEW.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = NEW.item_id;
END;

CREATE TRIGGER item_fts_on_cast_remove AFTER DELETE ON item_person
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = OLD.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = OLD.item_id;
END;

CREATE TRIGGER item_fts_on_tag_add AFTER INSERT ON media_info
WHEN (SELECT kind FROM file WHERE id = NEW.file_id) = 'audio'
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT i.rowid FROM item i JOIN file f ON f.item_id = i.id WHERE f.id = NEW.file_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search
    WHERE item_id = (SELECT item_id FROM file WHERE id = NEW.file_id);
END;

CREATE TRIGGER item_fts_on_tag_change AFTER UPDATE OF probe_json ON media_info
WHEN (SELECT kind FROM file WHERE id = NEW.file_id) = 'audio'
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT i.rowid FROM item i JOIN file f ON f.item_id = i.id WHERE f.id = NEW.file_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search
    WHERE item_id = (SELECT item_id FROM file WHERE id = NEW.file_id);
END;

CREATE TRIGGER item_fts_on_artist_edit_add AFTER INSERT ON track_edit
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = NEW.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = NEW.item_id;
END;

CREATE TRIGGER item_fts_on_artist_edit_change AFTER UPDATE ON track_edit
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = NEW.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = NEW.item_id;
END;

CREATE TRIGGER item_fts_on_artist_edit_remove AFTER DELETE ON track_edit
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = OLD.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search WHERE item_id = OLD.item_id;
END;

-- Another name for the album artist: which tags name somebody else changes with it.
CREATE TRIGGER item_fts_on_artist_name AFTER UPDATE OF title ON item
WHEN NEW.kind = 'artist' AND OLD.title IS NOT NEW.title
BEGIN
    DELETE FROM item_fts WHERE rowid IN (
        SELECT t.rowid FROM item al JOIN item t ON t.parent_id = al.id WHERE al.parent_id = NEW.id AND t.kind = 'track');
    INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
    SELECT item_row, title, original_title, overview, people, artist FROM item_search
    WHERE item_id IN (SELECT t.id FROM item al JOIN item t ON t.parent_id = al.id WHERE al.parent_id = NEW.id AND t.kind = 'track');
END;

INSERT INTO item_fts(rowid, title, original_title, overview, people, artist)
SELECT item_row, title, original_title, overview, people, artist FROM item_search;
