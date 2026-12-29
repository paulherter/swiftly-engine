-- 0016 (LATEST-1): `/Items/Latest` reads the newest items of one kind. Without this index the
-- planner scanned and sorted every item for the episode query.
CREATE INDEX IF NOT EXISTS item_kind_added ON item(kind, added_at DESC, id);
