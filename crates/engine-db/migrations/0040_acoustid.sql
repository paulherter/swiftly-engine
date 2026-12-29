-- 0040 (AcoustID, D6): the result of the audio fingerprint lookup per track file, so a file is
-- never fingerprinted twice. `state`: skipped | matched | unsure | accepted | none | failed.
-- Files are never written to; the ids that are in use also land in `provider_ref`. Additive and
-- re-runnable.
CREATE TABLE IF NOT EXISTS acoustid_result (
    file_id BLOB NOT NULL PRIMARY KEY REFERENCES file(id) ON DELETE CASCADE,
    item_id BLOB NOT NULL REFERENCES item(id) ON DELETE CASCADE,
    state TEXT NOT NULL,
    score REAL,
    recording_id TEXT,
    release_id TEXT,
    title TEXT,
    artist TEXT,
    album TEXT,
    checked_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS acoustid_result_state ON acoustid_result(state, score);
