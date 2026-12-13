-- usage_picos in the main ledger remains the debit used for quota enforcement.
-- Gross usage and the unrecovered part of the tool quote survive log retention.
CREATE TABLE value_quota_tool_charges (
    request_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    window_json TEXT NOT NULL CHECK(json_valid(window_json)),
    limit_picos TEXT NOT NULL,
    debit_ceiling_picos TEXT,
    gross_picos TEXT NOT NULL DEFAULT '0',
    quoted_picos TEXT NOT NULL,
    missing_tool_picos TEXT NOT NULL,
    evidence_json TEXT CHECK(evidence_json IS NULL OR json_valid(evidence_json)),
    text_bound_picos TEXT NOT NULL,
    verified_picos TEXT NOT NULL DEFAULT '0',
    PRIMARY KEY(request_id,attempt_id),
    FOREIGN KEY(request_id,attempt_id) REFERENCES value_quota_attempts(request_id,attempt_id)
) STRICT;
