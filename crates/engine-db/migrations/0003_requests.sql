-- M7: media requests. Additive only: columns for the Arr choices, progress and the poster.
ALTER TABLE arr_service ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
ALTER TABLE arr_service ADD COLUMN series_type TEXT;
ALTER TABLE arr_service ADD COLUMN minimum_availability TEXT;
ALTER TABLE request ADD COLUMN year INT;
ALTER TABLE request ADD COLUMN poster TEXT;
ALTER TABLE request ADD COLUMN profile_id INT;
ALTER TABLE request ADD COLUMN root_folder TEXT;
ALTER TABLE request ADD COLUMN tags TEXT NOT NULL DEFAULT '[]';
ALTER TABLE request ADD COLUMN series_type TEXT;
ALTER TABLE request ADD COLUMN progress INT;
ALTER TABLE request_season ADD COLUMN episodes INT NOT NULL DEFAULT 0;
CREATE INDEX request_user ON request(user_id, created_at);
CREATE INDEX request_title ON request(media_kind, tmdb_id);
CREATE INDEX request_state ON request(state);
CREATE UNIQUE INDEX request_active_movie ON request(tmdb_id, is_4k) WHERE media_kind = 'movie' AND tmdb_id IS NOT NULL AND state NOT IN ('declined','failed');
