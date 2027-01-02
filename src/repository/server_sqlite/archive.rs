//! A block is the unit of cold storage, never the unit of accounting. The
//! request key, revision, digest of the *original bytes*, export sequence and
//! every SQL predicate stay in usage_records. A late write first restores the
//! original block in the same IMMEDIATE transaction as the revision.
use super::*;
use crate::domain::usage::history::ProviderUsageStatistics;
use rusqlite::OptionalExtension;
use serde_json::value::RawValue;
use std::io::Write;

mod maintenance;
#[cfg(test)]
pub(crate) use maintenance::archive_for_test;
pub(super) use maintenance::{eligible, unpinned};
pub(crate) use maintenance::{maintain, Cursor};

const MAX_BYTES: usize = 128 * 1024;
const MAX_ROWS: usize = 64;
// Each length-prefixed original carries the hash of its SQL projection.
// The block digest binds both together, so readers can check the projection
// without reparsing the original into a second tree of raw JSON values.
// v13: LE u32 length, request + projection SHA-256, LE u64 quota tokens,
// one user-request flag, followed by the original UTF-8 JSON bytes.
const MEMBER_HEADER: usize = 4 + 32 + 8 + 1;

fn view_digest(request: &str, view: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update((request.len() as u64).to_le_bytes())
        .chain_update(request.as_bytes())
        .chain_update(view.as_bytes())
        .finalize()
        .into()
}
const HOUR: i64 = 3_600_000;

// Keep the exact JSON representation of SQL inputs, including missing fields
// and latencies outside i64. Never deserialize the projection as a UsageLog.
fn projection(raw: &str) -> anyhow::Result<String> {
    let mut fields: BTreeMap<String, &RawValue> = serde_json::from_str(raw)?;
    fields.retain(|key, _| {
        matches!(
            key.as_str(),
            "app"
                | "isHealthCheck"
                | "recordKind"
                | "dataSource"
                | "providerHealthFingerprint"
                | "requestedModel"
                | "statusCode"
                | "durationMs"
                | "routerExportSequence"
                | "routerLastSyncedAtMs"
                | "routerNextSyncAttemptAtMs"
                | "startedAtMs"
                | "userEmail"
                | "streamStatus"
                | "usageRevision"
                | "quotaAttribution"
                | "usageState"
                | "outcome"
                | "failureKind"
                | "attemptCount"
                | "shareId"
                | "valueResources"
        )
    });
    Ok(serde_json::to_string(&fields)?)
}

#[derive(Debug, Default, Eq, PartialEq)]
struct Totals {
    requests: u64,
    successes: u64,
    latency: u128,
    last: i64,
}
type Hours = BTreeMap<(String, String, i64), Totals>;

fn observe(hours: &mut Hours, log: &UsageLog) -> anyhow::Result<()> {
    if !log.is_health_check {
        let created = i64::try_from(log.created_at_ms)?;
        let v = hours
            .entry((
                log.provider_id.clone(),
                log.app.as_str().to_owned(),
                created / HOUR * HOUR,
            ))
            .or_default();
        v.requests += 1;
        v.successes += u64::from((200..400).contains(&log.status_code));
        v.latency = v.latency.saturating_add(log.duration_ms);
        v.last = v.last.max(created);
    }
    Ok(())
}

struct Entry {
    raw: String,
    view_sha: [u8; 32],
    quota: (u64, u64),
    // Only full verification (including thaw) decodes every member up front.
    verified: Option<Box<UsageLog>>,
}
struct Block {
    id: i64,
    entries: BTreeMap<String, Entry>,
}

impl Block {
    fn load(c: &Connection, id: i64) -> anyhow::Result<Self> {
        let (blob, size, count, sha): (Vec<u8>, usize, usize, String) = c
            .query_row(
                "SELECT data,raw_bytes,members,raw_sha256 FROM usage_archive_blocks
             WHERE id=? AND length(data) BETWEEN 1 AND 131072",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .context("missing Usage archive block")?;
        ensure!(
            (1..=MAX_BYTES).contains(&size) && (1..=MAX_ROWS).contains(&count),
            "invalid Usage archive size"
        );
        let bytes = zstd::bulk::decompress(&blob, size).context("decode Usage archive")?;
        ensure!(
            bytes.len() == size && sha256_hex(&bytes) == sha,
            "Usage archive digest mismatch"
        );
        let mut entries = BTreeMap::new();
        let mut rest = bytes.as_slice();
        for _ in 0..count {
            let (prefix, data) = rest.split_at_checked(4).context("truncated Usage block")?;
            let len = u32::from_le_bytes(prefix.try_into()?) as usize;
            let (view_sha, data) = data
                .split_at_checked(32)
                .context("truncated Usage projection digest")?;
            let (tokens, data) = data.split_at_checked(8).context("truncated Usage tokens")?;
            let (&request, data) = data.split_first().context("missing Usage request flag")?;
            ensure!(request <= 1, "invalid Usage request flag");
            let (raw, next) = data.split_at_checked(len).context("truncated Usage row")?;
            let entry = Entry {
                raw: std::str::from_utf8(raw)?.to_owned(),
                view_sha: view_sha.try_into()?,
                quota: (u64::from_le_bytes(tokens.try_into()?), u64::from(request)),
                verified: None,
            };
            ensure!(
                entries.insert(sha256_hex(raw), entry).is_none(),
                "duplicate Usage archive member"
            );
            rest = next;
        }
        ensure!(rest.is_empty(), "trailing Usage archive data");
        Ok(Self { id, entries })
    }

    fn validate(&mut self, c: &Connection) -> anyhow::Result<()> {
        let mut expected = Hours::new();
        for item in self.entries.values_mut() {
            let log = serde_json::from_str(&item.raw)?;
            observe(&mut expected, &log)?;
            ensure!(
                item.quota == log.share_quota_contribution(),
                "Usage archived quota mismatch"
            );
            item.verified = Some(Box::new(log));
        }
        let mut q=c.prepare_cached("SELECT provider_id,app,hour_ms,requests,successes,latency_ms,last_ms FROM usage_archive_hourly WHERE archive_id=?")?;
        let mut rows = q.query([self.id])?;
        while let Some(r) = rows.next()? {
            let key = (r.get(0)?, r.get(1)?, r.get(2)?);
            let value = Totals {
                requests: r.get(3)?,
                successes: r.get(4)?,
                latency: r.get_ref(5)?.as_str()?.parse()?,
                last: r.get(6)?,
            };
            ensure!(
                expected.remove(&key) == Some(value),
                "Usage archive statistics mismatch"
            );
        }
        ensure!(expected.is_empty(), "missing Usage archive statistics");
        let linked: usize = c.query_row(
            "SELECT count(*) FROM usage_records WHERE archive_id=?",
            [self.id],
            |r| r.get(0),
        )?;
        ensure!(linked == self.entries.len(), "incomplete Usage archive");
        Ok(())
    }
}

/// Per-statement cache. It never outlives the read snapshot or retains more
/// than one bounded block. Callers with a row cursor must keep it open.
#[derive(Default)]
pub(super) struct Reader {
    block: Option<Block>,
    verify: bool,
}

impl Reader {
    pub(super) fn verifying() -> Self {
        Self {
            block: None,
            verify: true,
        }
    }

    fn member(
        &mut self,
        c: &Connection,
        id: i64,
        row: &rusqlite::Row<'_>,
        col: usize,
    ) -> anyhow::Result<&mut Entry> {
        if self.block.as_ref().is_none_or(|b| b.id != id) {
            let mut block = Block::load(c, id)?;
            if self.verify {
                block.validate(c)?;
            }
            self.block = Some(block);
        }
        let entry = self
            .block
            .as_mut()
            .context("missing Usage block")?
            .entries
            .get_mut(row.get_ref(col + 1)?.as_str()?)
            .context("Usage archive member digest mismatch")?;
        ensure!(
            entry.view_sha
                == view_digest(row.get_ref(col + 3)?.as_str()?, row.get_ref(col)?.as_str()?),
            "Usage archive projection mismatch"
        );
        Ok(entry)
    }

    // Same selection, checksum and snapshot as a full visit. Do not parse
    // every original JSON again just to admit a quota-limited Share request.
    pub(super) fn quota(
        &mut self,
        c: &Connection,
        row: &rusqlite::Row<'_>,
    ) -> anyhow::Result<(u64, u64)> {
        if let Some(id) = row.get(2)? {
            Ok(self.member(c, id, row, 0)?.quota)
        } else {
            Ok(self.row(c, row, 0)?.share_quota_contribution())
        }
    }

    pub(super) fn row(
        &mut self,
        c: &Connection,
        row: &rusqlite::Row<'_>,
        col: usize,
    ) -> anyhow::Result<UsageLog> {
        let mut log = if let Some(id) = row.get(col + 2)? {
            let entry = self.member(c, id, row, col)?;
            match entry.verified.take() {
                Some(log) => *log,
                None => serde_json::from_str(&entry.raw)?,
            }
        } else {
            history::decode(row.get_ref(col)?.as_str()?, row.get_ref(col + 1)?.as_str()?)?
        };
        ensure!(
            log.request_id == row.get_ref(col + 3)?.as_str()?,
            "Usage request ID mismatch"
        );
        // Display-only metadata may come from a newer writer or be absent from a backup.
        log.share_block = row
            .get_ref("share_block")
            .ok()
            .and_then(|raw| raw.as_str().ok())
            .and_then(|raw| serde_json::from_str(raw).ok());
        Ok(log)
    }
}

// Read-only backups may predate the optional column.
pub(super) fn usage_columns(c: &Connection) -> anyhow::Result<&'static str> {
    Ok(if super::schema::has_share_block(c)? {
        "payload_json,payload_sha256,archive_id,request_id,share_block"
    } else {
        "payload_json,payload_sha256,archive_id,request_id"
    })
}

pub(super) fn request(c: &Connection, id: &str) -> anyhow::Result<Option<UsageLog>> {
    let columns = usage_columns(c)?;
    let mut q = c.prepare_cached(&format!(
        "SELECT {columns} FROM usage_records WHERE request_id=?"
    ))?;
    let mut rows = q.query([id])?;
    rows.next()?
        .map(|r| Reader::default().row(c, r, 0))
        .transpose()
}

pub(super) fn thaw(tx: &Transaction<'_>, request: &str, revision: i64) -> anyhow::Result<bool> {
    let id:Option<i64> = tx.query_row("SELECT archive_id FROM usage_records WHERE request_id=? AND usage_revision<=? AND archive_id IS NOT NULL",
        params![request,revision], |r|r.get(0)).optional()?;
    let Some(id) = id else { return Ok(false) };
    let mut block = Block::load(tx, id)?;
    block.validate(tx)?;
    let mut update = tx.prepare_cached(
        "UPDATE usage_records SET payload_json=?1,archive_id=NULL
        WHERE archive_id=?2 AND request_id=?3 AND payload_json=?4 AND payload_sha256=?5",
    )?;
    for (hash, entry) in block.entries {
        let view = projection(&entry.raw)?;
        let request = entry
            .verified
            .context("missing verified Usage row")?
            .request_id;
        ensure!(
            entry.view_sha == view_digest(&request, &view),
            "Usage thaw projection mismatch"
        );
        ensure!(
            update.execute(params![entry.raw, id, request, view, hash])? == 1,
            "Usage thaw identity mismatch"
        );
    }
    tx.execute("DELETE FROM usage_archive_blocks WHERE id=?", [id])?;
    Ok(true)
}

// Cutoff can bisect an hour. Only read the partial hour's cold projections.
// Combine those rows, hot requests, and whole cold buckets in one snapshot.
pub(super) fn provider_statistics(
    c: &Connection,
    provider: &str,
    app: &str,
    cutoff: i64,
) -> anyhow::Result<ProviderUsageStatistics> {
    let end = cutoff.saturating_add((HOUR - cutoff % HOUR) % HOUR);
    let mut q = if schema::has_statistics_index(c)? {
        c.prepare_cached(history::PROVIDER_STATISTICS_SQL)?
    } else {
        c.prepare_cached(&history::PROVIDER_STATISTICS_SQL.replace(
            "usage_provider_statistics_idx_v2",
            "usage_provider_statistics_idx",
        ))?
    };
    let mut rows = q.query(params![provider, app, cutoff, end])?;
    let mut stats = ProviderUsageStatistics::default();
    while let Some(r) = rows.next()? {
        let time = u128::try_from(r.get::<_, i64>(0)?)?;
        let latency = r.get_ref(2)?.as_str()?.parse::<u128>()?;
        if let Some(n) = r.get::<_, Option<u64>>(3)? {
            let good = r.get::<_, u64>(4)?;
            stats.requests = stats.requests.saturating_add(n);
            stats.successes = stats.successes.saturating_add(good);
            stats.failures = stats
                .failures
                .saturating_add(n.checked_sub(good).context("invalid Usage counts")?);
            stats.latency_total_ms = stats.latency_total_ms.saturating_add(latency);
            stats.last_request_at_ms = Some(stats.last_request_at_ms.unwrap_or_default().max(time));
        } else {
            stats.observe(time, r.get(1)?, latency);
        }
    }
    Ok(stats)
}
