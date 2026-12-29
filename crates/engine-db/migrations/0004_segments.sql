-- B1: intro/recap/outro/preview segments per item. Additive; independent of other migrations.
CREATE TABLE media_segment (
    id BLOB PRIMARY KEY, item_id BLOB NOT NULL, kind TEXT NOT NULL, start_ms INT NOT NULL, end_ms INT NOT NULL,
    source TEXT NOT NULL, confidence INT NOT NULL, rule_version INT NOT NULL DEFAULT 1, deleted INT NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX media_segment_item ON media_segment(item_id, deleted);
-- Remembers that a source ran for an item even when it found nothing.
CREATE TABLE media_segment_run (
    item_id BLOB NOT NULL, source TEXT NOT NULL, rule_version INT NOT NULL, at INT NOT NULL,
    PRIMARY KEY (item_id, source)
) STRICT;
