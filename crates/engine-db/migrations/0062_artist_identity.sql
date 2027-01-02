-- 0062 (Music): artists of one name are told apart by their MusicBrainz id. Until now the name alone
-- was the artist, and a name looked up online got the id of whoever scored best, for good.
-- Every folder of a music library is read once more by the next scan (fingerprint 1, what
-- `READ_BY_OLDER_RULES` is; the stored tags are used, no file is opened): it parts who was one by
-- mistake. Nothing is deleted here. The answers of the old lookup go; the ids it gave stay until the
-- new lookup has looked at them (they have confidence 0.8, those of the new one 0.85). Re-runnable.
UPDATE dir SET fingerprint = 1
WHERE fingerprint <> 0 AND library_id IN (SELECT id FROM library WHERE kind = 'music');

DELETE FROM setting WHERE key LIKE 'mb.artist.%';
