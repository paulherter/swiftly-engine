-- 0018: the search index follows every change of a title, original title, overview or cast. Before,
-- only the scan refreshed it, so the German title from the metadata job or the import was not
-- findable (only the file name's title was). Triggers keep it in step from now on; the index is
-- rebuilt once. IF NOT EXISTS lets the script run again.
CREATE TRIGGER IF NOT EXISTS item_fts_on_text AFTER UPDATE OF title, original_title, overview ON item
BEGIN
    DELETE FROM item_fts WHERE rowid = NEW.rowid;
    INSERT INTO item_fts(rowid, title, original_title, overview, people)
    SELECT NEW.rowid, NEW.title, COALESCE(NEW.original_title, ''), COALESCE(NEW.overview, ''),
        COALESCE((SELECT group_concat(p.name, ' ') FROM item_person ip JOIN person p ON p.id = ip.person_id WHERE ip.item_id = NEW.id), '');
END;

CREATE TRIGGER IF NOT EXISTS item_fts_on_cast_add AFTER INSERT ON item_person
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = NEW.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people)
    SELECT rowid, title, COALESCE(original_title, ''), COALESCE(overview, ''),
        COALESCE((SELECT group_concat(p.name, ' ') FROM item_person ip JOIN person p ON p.id = ip.person_id WHERE ip.item_id = item.id), '')
    FROM item WHERE id = NEW.item_id;
END;

CREATE TRIGGER IF NOT EXISTS item_fts_on_cast_remove AFTER DELETE ON item_person
BEGIN
    DELETE FROM item_fts WHERE rowid = (SELECT rowid FROM item WHERE id = OLD.item_id);
    INSERT INTO item_fts(rowid, title, original_title, overview, people)
    SELECT rowid, title, COALESCE(original_title, ''), COALESCE(overview, ''),
        COALESCE((SELECT group_concat(p.name, ' ') FROM item_person ip JOIN person p ON p.id = ip.person_id WHERE ip.item_id = item.id), '')
    FROM item WHERE id = OLD.item_id;
END;

DELETE FROM item_fts;
INSERT INTO item_fts(rowid, title, original_title, overview, people)
SELECT rowid, title, COALESCE(original_title, ''), COALESCE(overview, ''),
    COALESCE((SELECT group_concat(p.name, ' ') FROM item_person ip JOIN person p ON p.id = ip.person_id WHERE ip.item_id = item.id), '')
FROM item;
