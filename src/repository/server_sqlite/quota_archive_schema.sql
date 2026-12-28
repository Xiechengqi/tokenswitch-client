-- Immutable revision payloads remain addressable by their original watermark.
-- Only the last equivalent Usage revision and the storage location may advance.
CREATE TABLE quota_archive_blocks(
    id INTEGER PRIMARY KEY,
    data BLOB NOT NULL,
    raw_bytes INTEGER NOT NULL CHECK(raw_bytes BETWEEN 1 AND 131072),
    members INTEGER NOT NULL CHECK(members BETWEEN 1 AND 256),
    raw_sha256 TEXT NOT NULL
) STRICT;
ALTER TABLE quota_usage_entries ADD COLUMN archive_id INTEGER REFERENCES quota_archive_blocks(id);
ALTER TABLE quota_usage_entries ADD COLUMN through_revision INTEGER CHECK(through_revision > usage_revision);
ALTER TABLE quota_usage_entries ADD COLUMN through_sha256 TEXT;
CREATE INDEX quota_archive_members ON quota_usage_entries(archive_id) WHERE archive_id IS NOT NULL;
CREATE INDEX quota_hot_started ON quota_usage_entries(started_at_ms,watermark) WHERE archive_id IS NULL;

-- One row for the entire Client. Do not count historical rows on admission.
CREATE TABLE quota_storage(
    id INTEGER PRIMARY KEY CHECK(id=1),
    requests INTEGER NOT NULL CHECK(requests>=0),
    archived INTEGER NOT NULL CHECK(archived>=0),
    hot_bytes INTEGER NOT NULL CHECK(hot_bytes>=0),
    archived_bytes INTEGER NOT NULL CHECK(archived_bytes>=0)
) STRICT;
INSERT INTO quota_storage SELECT 1,
    (SELECT COUNT(*) FROM (SELECT request_id FROM quota_usage_entries GROUP BY request_id)),
    0,COALESCE(SUM(length(CAST(payload_json AS BLOB))),0),0 FROM quota_usage_entries;
