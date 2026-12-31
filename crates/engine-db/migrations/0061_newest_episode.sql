-- 0061: when the newest episode of a series came (Unix ms), for "recently added". A series itself
-- carries the date of its oldest file. Asked of the episodes for every list it took 0.3 s with 5000
-- series and 200000 episodes; kept here it reads like any other date. The triggers hold it right
-- whatever writes the episodes: a scan, a deletion, a season that moves to another series.
-- The index leads to the newest episode of a season in one step, so a change costs the same in a
-- season of ten episodes and in one of ten thousand. The plus signs keep SQLite on the way down from
-- the series: in a new database without statistics it chose the index over the kind. Re-runnable.
CREATE INDEX IF NOT EXISTS item_episode_newest ON item(parent_id, added_at)
WHERE kind = 'episode' AND missing_since IS NULL;

ALTER TABLE item ADD COLUMN newest_episode_at INT;

UPDATE item SET newest_episode_at = (
        SELECT MAX((SELECT MAX(e.added_at) FROM item e
                    WHERE e.parent_id = s.id AND e.kind = 'episode' AND e.missing_since IS NULL))
        FROM item s WHERE s.parent_id = item.id AND +s.kind = 'season')
WHERE kind = 'series';

DROP TRIGGER IF EXISTS item_newest_episode_add;
CREATE TRIGGER item_newest_episode_add AFTER INSERT ON item
WHEN NEW.kind = 'episode' AND NEW.missing_since IS NULL AND NEW.parent_id IS NOT NULL
BEGIN
    UPDATE item SET newest_episode_at = NEW.added_at
    WHERE +kind = 'series' AND id = (SELECT parent_id FROM item WHERE id = NEW.parent_id)
        AND (newest_episode_at IS NULL OR newest_episode_at < NEW.added_at);
END;

-- Only a change that can touch the newest one looks for it again.
DROP TRIGGER IF EXISTS item_newest_episode_change;
CREATE TRIGGER item_newest_episode_change AFTER UPDATE OF added_at, missing_since, parent_id, kind ON item
WHEN (OLD.kind = 'episode' OR NEW.kind = 'episode')
    AND (OLD.added_at IS NOT NEW.added_at OR OLD.missing_since IS NOT NEW.missing_since
         OR OLD.parent_id IS NOT NEW.parent_id OR OLD.kind IS NOT NEW.kind)
BEGIN
    UPDATE item SET newest_episode_at = (
        SELECT MAX((SELECT MAX(e.added_at) FROM item e
                    WHERE e.parent_id = s.id AND e.kind = 'episode' AND e.missing_since IS NULL))
        FROM item s WHERE s.parent_id = item.id AND +s.kind = 'season')
    WHERE +kind = 'series'
        AND id IN (SELECT parent_id FROM item WHERE id IN (OLD.parent_id, NEW.parent_id))
        AND (newest_episode_at IS NULL OR newest_episode_at <= OLD.added_at OR newest_episode_at < NEW.added_at);
END;

DROP TRIGGER IF EXISTS item_newest_episode_gone;
CREATE TRIGGER item_newest_episode_gone AFTER DELETE ON item
WHEN OLD.kind = 'episode'
BEGIN
    UPDATE item SET newest_episode_at = (
        SELECT MAX((SELECT MAX(e.added_at) FROM item e
                    WHERE e.parent_id = s.id AND e.kind = 'episode' AND e.missing_since IS NULL))
        FROM item s WHERE s.parent_id = item.id AND +s.kind = 'season')
    WHERE +kind = 'series' AND newest_episode_at <= OLD.added_at
        AND id = (SELECT parent_id FROM item WHERE id = OLD.parent_id);
END;

DROP TRIGGER IF EXISTS item_newest_season_change;
CREATE TRIGGER item_newest_season_change AFTER UPDATE OF parent_id, kind ON item
WHEN (OLD.kind = 'season' OR NEW.kind = 'season')
    AND (OLD.parent_id IS NOT NEW.parent_id OR OLD.kind IS NOT NEW.kind)
BEGIN
    UPDATE item SET newest_episode_at = (
        SELECT MAX((SELECT MAX(e.added_at) FROM item e
                    WHERE e.parent_id = s.id AND e.kind = 'episode' AND e.missing_since IS NULL))
        FROM item s WHERE s.parent_id = item.id AND +s.kind = 'season')
    WHERE +kind = 'series' AND id IN (OLD.parent_id, NEW.parent_id);
END;

DROP TRIGGER IF EXISTS item_newest_season_gone;
CREATE TRIGGER item_newest_season_gone AFTER DELETE ON item
WHEN OLD.kind = 'season'
BEGIN
    UPDATE item SET newest_episode_at = (
        SELECT MAX((SELECT MAX(e.added_at) FROM item e
                    WHERE e.parent_id = s.id AND e.kind = 'episode' AND e.missing_since IS NULL))
        FROM item s WHERE s.parent_id = item.id AND +s.kind = 'season')
    WHERE +kind = 'series' AND id = OLD.parent_id;
END;
