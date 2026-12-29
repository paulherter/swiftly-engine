-- 0001_init: the full schema of ARCHITECTURE.md 4. Every table is STRICT; JSON is TEXT.
-- Ids are BLOB(16), times are Unix ms (INT), mtime_ns is nanoseconds.

CREATE TABLE library (
    id BLOB PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL, roots TEXT NOT NULL,
    language TEXT, country TEXT, scan_rule_version INT NOT NULL DEFAULT 0, music_enabled INT NOT NULL DEFAULT 0,
    created_at INT NOT NULL, last_scan_at INT, state TEXT NOT NULL,
    rev INT NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX library_rev ON library(rev);

CREATE TABLE dir (
    id BLOB PRIMARY KEY, library_id BLOB NOT NULL REFERENCES library(id), path TEXT NOT NULL,
    parent_id BLOB, fingerprint INT NOT NULL DEFAULT 0, mtime_ns INT NOT NULL DEFAULT 0, num_subdirs INT NOT NULL DEFAULT 0,
    seen_at INT NOT NULL, missing_since INT, unreadable_since INT,
    UNIQUE (library_id, path)
) STRICT;
CREATE INDEX dir_missing ON dir(missing_since) WHERE missing_since IS NOT NULL;
CREATE INDEX dir_parent ON dir(parent_id);

CREATE TABLE item (
    rowid INTEGER PRIMARY KEY, id BLOB UNIQUE NOT NULL, library_id BLOB NOT NULL REFERENCES library(id),
    kind TEXT NOT NULL, parent_id BLOB REFERENCES item(id), logical_key TEXT NOT NULL, content_key TEXT NOT NULL,
    title TEXT NOT NULL, original_title TEXT, sort_title TEXT NOT NULL, year INT, premiere_at INT, overview TEXT, tagline TEXT,
    runtime_ms INT, official_rating TEXT, community_rating REAL, critic_rating INT, confidence TEXT NOT NULL,
    locked_fields TEXT NOT NULL DEFAULT '[]',
    added_at INT NOT NULL, modified_at INT NOT NULL, metadata_at INT, missing_since INT,
    rev INT NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX item_rev ON item(rev);
CREATE INDEX item_lib_kind_sort ON item(library_id, kind, sort_title);
CREATE INDEX item_parent_kind ON item(parent_id, kind);
CREATE INDEX item_lib_logical ON item(library_id, logical_key);
CREATE INDEX item_content_key ON item(content_key);
CREATE INDEX item_added ON item(added_at);
CREATE INDEX item_missing ON item(missing_since) WHERE missing_since IS NOT NULL;

CREATE TABLE file (
    id BLOB PRIMARY KEY, dir_id BLOB NOT NULL REFERENCES dir(id), name TEXT NOT NULL, size INT NOT NULL, mtime_ns INT NOT NULL,
    kind TEXT NOT NULL, item_id BLOB REFERENCES item(id), part_no INT, version_label TEXT,
    probe_tier INT NOT NULL DEFAULT 0, missing_since INT, unreadable_since INT, inode INT,
    UNIQUE (dir_id, name)
) STRICT;
CREATE INDEX file_item ON file(item_id);
CREATE INDEX file_missing ON file(missing_since) WHERE missing_since IS NOT NULL;
CREATE INDEX file_inode ON file(inode, size, mtime_ns) WHERE inode IS NOT NULL;

CREATE TABLE movie (item_id BLOB PRIMARY KEY REFERENCES item(id), edition TEXT, is_3d INT NOT NULL DEFAULT 0) STRICT;
CREATE TABLE series (item_id BLOB PRIMARY KEY REFERENCES item(id), status TEXT, air_days TEXT, network TEXT) STRICT;
CREATE TABLE season (item_id BLOB PRIMARY KEY REFERENCES item(id), number INT) STRICT;
CREATE TABLE episode (
    item_id BLOB PRIMARY KEY REFERENCES item(id), number INT, end_number INT, abs_number INT, air_date INT,
    season_number INT, airs_before_season INT, airs_before_episode INT
) STRICT;
CREATE TABLE collection (item_id BLOB PRIMARY KEY REFERENCES item(id), source TEXT NOT NULL, owner_user_id BLOB) STRICT;
CREATE TABLE collection_item (
    collection_id BLOB NOT NULL REFERENCES collection(item_id), item_id BLOB NOT NULL REFERENCES item(id), ord INT NOT NULL,
    PRIMARY KEY (collection_id, item_id)
) STRICT;
CREATE INDEX collection_item_item ON collection_item(item_id);

CREATE TABLE media_info (
    file_id BLOB PRIMARY KEY REFERENCES file(id), container TEXT, duration_ms INT, bitrate INT, size_mtime_key TEXT,
    probe_json TEXT, keyframes BLOB, keyframe_source TEXT, probed_at INT
) STRICT;
CREATE TABLE media_stream (
    file_id BLOB NOT NULL REFERENCES file(id), idx INT NOT NULL, kind TEXT, codec TEXT, profile TEXT, level INT, language TEXT, title TEXT,
    is_default INT, is_forced INT, is_hi INT, is_external INT, external_path TEXT, width INT, height INT, bit_depth INT, frame_rate REAL,
    channels INT, sample_rate INT, channel_layout TEXT, video_range TEXT, dv_profile INT, dv_level INT, dv_bl_compat_id INT, dv_el_present INT, hdr10plus INT,
    color_primaries TEXT, color_transfer TEXT, color_space TEXT, color_range TEXT, bit_rate INT,
    PRIMARY KEY (file_id, idx)
) STRICT;
CREATE TABLE chapter (
    file_id BLOB NOT NULL REFERENCES file(id), idx INT NOT NULL, start_ms INT NOT NULL, name TEXT, image_tag TEXT,
    PRIMARY KEY (file_id, idx)
) STRICT;

CREATE TABLE image (
    id BLOB PRIMARY KEY, owner_kind TEXT NOT NULL, owner_id BLOB NOT NULL, kind TEXT NOT NULL, idx INT NOT NULL, source TEXT NOT NULL,
    path TEXT NOT NULL, width INT, height INT, blurhash TEXT, dominant_rgb INT, tag TEXT NOT NULL, fetched_at INT NOT NULL
) STRICT;
CREATE UNIQUE INDEX image_owner ON image(owner_kind, owner_id, kind, idx);

CREATE TABLE person (id BLOB PRIMARY KEY, name TEXT NOT NULL, sort_name TEXT, tmdb_id INT, overview TEXT, birth_date INT) STRICT;
CREATE TABLE item_person (
    item_id BLOB NOT NULL REFERENCES item(id), person_id BLOB NOT NULL REFERENCES person(id), role TEXT, kind TEXT NOT NULL, ord INT NOT NULL DEFAULT 0,
    PRIMARY KEY (item_id, person_id, kind)
) STRICT;
CREATE INDEX item_person_person ON item_person(person_id);
CREATE TABLE item_value (
    item_id BLOB NOT NULL REFERENCES item(id), kind TEXT NOT NULL, value TEXT NOT NULL,
    PRIMARY KEY (item_id, kind, value)
) STRICT;
CREATE INDEX item_value_kv ON item_value(kind, value);

CREATE TABLE provider_ref (
    item_id BLOB NOT NULL REFERENCES item(id), provider TEXT NOT NULL, external_id TEXT NOT NULL, confidence REAL, fetched_at INT, etag TEXT,
    PRIMARY KEY (item_id, provider)
) STRICT;
CREATE INDEX provider_ref_ext ON provider_ref(provider, external_id);

CREATE TABLE item_redirect (old_id BLOB PRIMARY KEY, new_id BLOB NOT NULL, reason TEXT, at INT NOT NULL) STRICT;

-- Full-text search: trigram, own content, rowid = item.rowid. The writer keeps it current.
CREATE VIRTUAL TABLE item_fts USING fts5(title, original_title, overview, people, tokenize = 'trigram');

-- Music (created now, filled in the beta)
CREATE TABLE artist (item_id BLOB PRIMARY KEY REFERENCES item(id), mbid TEXT, sort_name TEXT) STRICT;
CREATE TABLE album (item_id BLOB PRIMARY KEY REFERENCES item(id), album_artist_id BLOB, year INT, mbid TEXT, disc_count INT) STRICT;
CREATE TABLE track (
    item_id BLOB PRIMARY KEY REFERENCES item(id), album_id BLOB REFERENCES item(id), disc INT, number INT, mbid TEXT,
    replaygain TEXT, raw_tags TEXT
) STRICT;

-- Users
CREATE TABLE user (
    id BLOB PRIMARY KEY, name TEXT NOT NULL UNIQUE, password_hash TEXT, auth_provider TEXT NOT NULL DEFAULT 'local', pin_hash TEXT,
    policy TEXT NOT NULL, config TEXT NOT NULL, created_at INT NOT NULL, last_login_at INT, failed_logins INT NOT NULL DEFAULT 0, locked_until INT,
    sync_epoch INT NOT NULL DEFAULT 0
) STRICT;
-- No FK on item: user data survives purge, library re-creation and moves (key = item.content_key).
CREATE TABLE user_item_data (
    user_id BLOB NOT NULL REFERENCES user(id), content_key TEXT NOT NULL, played INT NOT NULL DEFAULT 0, play_count INT NOT NULL DEFAULT 0,
    position_ms INT NOT NULL DEFAULT 0, is_favorite INT NOT NULL DEFAULT 0, rating REAL, last_played_at INT, updated_at INT NOT NULL,
    rev INT NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, content_key)
) STRICT;
CREATE INDEX user_item_data_resume ON user_item_data(user_id, position_ms) WHERE position_ms > 0;
CREATE INDEX user_item_data_played ON user_item_data(user_id, last_played_at);
CREATE INDEX user_item_data_rev ON user_item_data(user_id, rev);

CREATE TABLE device (
    id BLOB PRIMARY KEY, user_id BLOB NOT NULL REFERENCES user(id), device_id TEXT NOT NULL, name TEXT NOT NULL, app TEXT NOT NULL,
    app_version TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE, created_at INT NOT NULL, last_seen_at INT NOT NULL, last_ip TEXT
) STRICT;
CREATE INDEX device_user ON device(user_id);
CREATE TABLE api_key (
    id BLOB PRIMARY KEY, name TEXT NOT NULL, key_hash BLOB NOT NULL UNIQUE, key_enc BLOB, created_at INT NOT NULL, last_used_at INT
) STRICT;
CREATE TABLE play_session (
    id BLOB PRIMARY KEY, user_id BLOB NOT NULL, device_id BLOB, item_id BLOB NOT NULL, file_id BLOB, method TEXT, position_ms INT NOT NULL DEFAULT 0,
    is_paused INT NOT NULL DEFAULT 0, audio_idx INT, sub_idx INT, started_at INT NOT NULL, last_ping_at INT NOT NULL, expires_at INT
) STRICT;

-- Sync (2.7a)
CREATE TABLE sync_state (
    id INTEGER PRIMARY KEY CHECK (id = 1), seq INT NOT NULL, generation BLOB NOT NULL, horizon INT NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE sync_tombstone (
    seq INTEGER PRIMARY KEY, entity TEXT NOT NULL, id BLOB NOT NULL, library_id BLOB, at INT NOT NULL
) STRICT;
CREATE INDEX sync_tombstone_at ON sync_tombstone(at);

-- Operations
CREATE TABLE job (
    id BLOB PRIMARY KEY, kind TEXT NOT NULL, key TEXT NOT NULL, priority INT NOT NULL, state TEXT NOT NULL, attempts INT NOT NULL DEFAULT 0,
    not_before INT, leased_until INT, payload TEXT NOT NULL, progress TEXT NOT NULL, error TEXT, created_at INT NOT NULL, finished_at INT
) STRICT;
CREATE INDEX job_claim ON job(state, priority, not_before);
CREATE UNIQUE INDEX job_kind_key ON job(kind, key);
CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at INT NOT NULL) STRICT;
CREATE TABLE activity (
    id BLOB PRIMARY KEY, at INT NOT NULL, kind TEXT NOT NULL, user_id BLOB, item_id BLOB, text TEXT NOT NULL, severity TEXT NOT NULL
) STRICT;
CREATE TABLE arr_service (
    id BLOB PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, url TEXT NOT NULL, api_key_enc BLOB, profile_id INT, root_folder TEXT,
    is_4k INT NOT NULL DEFAULT 0, is_default INT NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE request (
    id BLOB PRIMARY KEY, user_id BLOB NOT NULL, media_kind TEXT NOT NULL, is_4k INT NOT NULL DEFAULT 0, tmdb_id INT, tvdb_id INT, title TEXT NOT NULL,
    state TEXT NOT NULL, approved_by BLOB, arr_service_id BLOB, arr_id INT, created_at INT NOT NULL, updated_at INT NOT NULL, error TEXT
) STRICT;
CREATE TABLE request_season (
    request_id BLOB NOT NULL REFERENCES request(id), season INT NOT NULL, state TEXT NOT NULL,
    PRIMARY KEY (request_id, season)
) STRICT;
