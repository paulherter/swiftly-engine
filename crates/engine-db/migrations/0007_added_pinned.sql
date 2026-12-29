-- M9: an imported "date added" (Jellyfin's DateCreated) must survive rescans, which otherwise
-- recompute item.added_at from the file dates. 1 = the stamp is pinned, files never move it.
ALTER TABLE item ADD COLUMN added_pinned INT NOT NULL DEFAULT 0;
