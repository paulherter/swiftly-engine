-- 0086 (automatic quality): whether two files of a title are the same cut, heard once per pair (`stamp` = size and time of both;
-- another stamp = heard again), and how fast the line of a person was from one network (`network` is a hash, no address).
CREATE TABLE IF NOT EXISTS same_cut (
    file_a BLOB NOT NULL REFERENCES file(id) ON DELETE CASCADE,
    file_b BLOB NOT NULL REFERENCES file(id) ON DELETE CASCADE,
    stamp TEXT NOT NULL,
    same INTEGER NOT NULL,
    shift_ms INTEGER NOT NULL,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (file_a, file_b)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS same_cut_b ON same_cut(file_b);
CREATE TABLE IF NOT EXISTS line_speed (
    user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    network TEXT NOT NULL,
    kbps INTEGER NOT NULL,
    measured_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, network)
) STRICT, WITHOUT ROWID;
