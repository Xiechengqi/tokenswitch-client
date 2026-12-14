-- Cold payloads and their read projections live in the same WAL, backup and
-- restore boundary. A revision thaws its whole (bounded) block atomically.
CREATE TABLE usage_archive_blocks (
    id INTEGER PRIMARY KEY,
    data BLOB NOT NULL CHECK (length(data) BETWEEN 1 AND 131072),
    raw_bytes INTEGER NOT NULL CHECK (raw_bytes BETWEEN 1 AND 131072),
    members INTEGER NOT NULL CHECK (members BETWEEN 1 AND 64),
    raw_sha256 TEXT NOT NULL
) STRICT;
ALTER TABLE usage_records ADD COLUMN archive_id INTEGER REFERENCES usage_archive_blocks(id);
CREATE INDEX usage_block_members ON usage_records(archive_id) WHERE archive_id IS NOT NULL;
CREATE INDEX usage_hot_created ON usage_records(created_at_ms,request_id,length(CAST(payload_json AS BLOB)))
    WHERE archive_id IS NULL;
CREATE INDEX usage_hot_stats ON usage_records(provider_id,app,created_at_ms,+status_code,+duration_ms_text)
    WHERE archive_id IS NULL AND is_health_check=0;

CREATE TABLE usage_archive_hourly (
    archive_id INTEGER NOT NULL REFERENCES usage_archive_blocks(id) ON DELETE CASCADE,
    provider_id TEXT NOT NULL,
    app TEXT NOT NULL,
    hour_ms INTEGER NOT NULL,
    requests INTEGER NOT NULL CHECK (requests > 0),
    successes INTEGER NOT NULL CHECK (successes BETWEEN 0 AND requests),
    latency_ms TEXT NOT NULL,
    last_ms INTEGER NOT NULL,
    PRIMARY KEY (archive_id,provider_id,app,hour_ms)
) STRICT, WITHOUT ROWID;
CREATE INDEX usage_archive_provider ON usage_archive_hourly(provider_id,app,hour_ms);
