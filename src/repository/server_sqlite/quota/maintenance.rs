//! Move settled, historical payloads into bounded, independently verified
//! blocks. Leave all range keys and digests in the original unique indexes.
use super::*;
use crate::domain::sharing::quota_cycle::{QuotaEventStatus, ResetCreditStatus};
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct Pins {
    pub(super) starts: BTreeMap<String, i64>,
    held: BTreeSet<String>,
}

impl Pins {
    pub(crate) fn from_shares(shares: &ShareStore) -> Self {
        let ledger = &shares.quota_cycle_ledger;
        let mut pins = Self::default();
        for source in ledger.sources.values() {
            // A missing window may be waiting for a correction. Keep it hot.
            pins.starts.insert(
                source.source_ref.clone(),
                source.cycle.as_ref().map_or(0, |c| c.starts_at_ms),
            );
        }
        for op in ledger.operations.values() {
            if matches!(
                op.status,
                ResetCreditStatus::Unknown
                    | ResetCreditStatus::Dispatched
                    | ResetCreditStatus::IntentDurable
            ) {
                pins.held.insert(op.source_ref.clone());
            }
        }
        for event in ledger.events.values() {
            if event.status == QuotaEventStatus::NeedsReconcile {
                pins.held.insert(event.source_ref.clone());
            }
        }
        for correction in ledger.corrections.iter().filter(|e| !e.applied) {
            if let Some(event) = ledger.events.get(&correction.event_key) {
                pins.held.insert(event.source_ref.clone());
            }
        }
        pins
    }

    fn protects(&self, source: &str, at: i64) -> bool {
        self.held.contains(source) || self.starts.get(source).is_none_or(|start| at >= *start)
    }
}

#[derive(Default)]
pub(crate) struct Cursor {
    after: Option<(i64, u64)>,
}

#[derive(Default)]
pub(crate) struct Report {
    pub more: bool,
    pub archived: usize,
    pub saved_bytes: usize,
}

fn settled(c: &Connection, ledger: &QuotaUsageLedger, id: &str) -> anyhow::Result<bool> {
    if ledger.recovery_required.contains_key(id)
        || counters::get(c, id)?.is_some()
        || !archive::unpinned(c, id)?
    {
        return Ok(false);
    }
    // Earlier pending entries may be packed only after a committed terminal
    // observation. A racing late revision is rechecked under the writer lock.
    let Some(head) = latest(c, id, true)?.filter(|e| !e.pending) else {
        return Ok(false);
    };
    // Usage details can already have been pruned. Compressed details passed
    // these checks on archival and a later write restores them first.
    let mut q=c.prepare_cached("SELECT payload_json,payload_sha256,archive_id,request_id FROM usage_records WHERE request_id=? AND archive_id IS NULL")?;
    let mut rows = q.query([id])?;
    if let Some(row) = rows.next()? {
        let log = archive::Reader::default().row(c, row, 0)?;
        return Ok(
            head.latest_revision() == log.usage_revision && archive::eligible(&log, now_ms())
        );
    }
    Ok(true)
}

pub(in crate::repository::server_sqlite) fn hot_days() -> i64 {
    std::env::var("TOKENSWITCH_QUOTA_LEDGER_HOT_DAYS")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|d| (1..=365).contains(d))
        .unwrap_or(7)
}

pub(crate) fn maintain(dir: &Path, pins: &Pins, cursor: &mut Cursor) -> anyhow::Result<Report> {
    if !is_committed(dir)?
        || crate::infra::resources::constrained()
        || fs2::available_space(dir)? < 16 * 1024 * 1024
    {
        return Ok(Report::default());
    }
    assert_committed(dir)?;
    let mut c = open_unpooled(&database_path(dir), false)?;
    c.busy_timeout(Duration::from_millis(25))?;
    let cutoff = now_ms().saturating_sub(hot_days() * 86_400_000);
    let report = page(&mut c, pins, cursor, cutoff)?;
    if report.archived > 0 {
        if let Err(error) = wal::checkpoint_after_share(&c, dir) {
            tracing::debug!(%error, "quota archive checkpoint deferred");
        }
    }
    Ok(report)
}

pub(super) fn page(
    c: &mut Connection,
    pins: &Pins,
    cursor: &mut Cursor,
    cutoff: i64,
) -> anyhow::Result<Report> {
    let mut after = cursor.after.unwrap_or((-1, 0));
    let mut data = Vec::new();
    let mut requests = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut report = Report::default();
    {
        let ledger = metadata(c)?;
        ensure!(
            ledger.integrity_error.is_none(),
            "quota ledger needs recovery"
        );
        let mut q=c.prepare("SELECT payload_json,payload_sha256,archive_id,through_revision,through_sha256,started_at_ms,watermark,source_ref,request_id FROM quota_usage_entries INDEXED BY quota_hot_started
            WHERE archive_id IS NULL AND (started_at_ms,watermark)>(?1,?2) AND started_at_ms<?3
            ORDER BY started_at_ms,watermark LIMIT ?4")?;
        let mut rows = q.query(params![after.0, after.1, cutoff, reader::MAX_ROWS + 1])?;
        let mut reader = reader::Reader::default();
        let mut scanned = 0;
        while let Some(row) = rows.next()? {
            let raw = row.get_ref(0)?.as_str()?.as_bytes();
            let size = raw.len() + 4;
            if scanned == reader::MAX_ROWS
                || (size <= reader::MAX_BYTES && data.len() + size > reader::MAX_BYTES)
            {
                report.more = true;
                break;
            }
            scanned += 1;
            after = (row.get(5)?, row.get(6)?);
            let source = row.get_ref(7)?.as_str()?;
            if size > reader::MAX_BYTES || pins.protects(source, after.0) {
                continue;
            }
            let entry = reader.row(c, row, 0)?;
            ensure!(
                entry.watermark == after.1
                    && entry.attribution.started_at_ms == after.0
                    && entry.attribution.source_ref == source
                    && entry.request_id == row.get_ref(8)?.as_str()?,
                "quota archive identity mismatch"
            );
            if !requests.contains(&entry.request_id) && !settled(c, &ledger, &entry.request_id)? {
                continue;
            }
            requests.insert(entry.request_id);
            data.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            data.extend_from_slice(raw);
            candidates.push((entry.watermark, row.get::<_, String>(1)?));
        }
    }
    if !candidates.is_empty() {
        let compressed = zstd::bulk::compress(&data, 3)?;
        let original_bytes = data.len() - 4 * candidates.len();
        if compressed.len() < original_bytes {
            ensure!(
                zstd::bulk::decompress(&compressed, data.len())? == data,
                "quota archive round trip mismatch"
            );
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let current = metadata(&tx)?;
            ensure!(
                current.integrity_error.is_none(),
                "quota ledger needs recovery"
            );
            for id in requests {
                ensure!(
                    settled(&tx, &current, &id)?,
                    "quota archive request no longer settled"
                );
            }
            tx.execute("INSERT INTO quota_archive_blocks(data,raw_bytes,members,raw_sha256) VALUES(?,?,?,?)",
              params![compressed,data.len(),candidates.len(),sha256_hex(&data)])?;
            let block = tx.last_insert_rowid();
            {
                let mut relocate = tx.prepare(
                    "UPDATE quota_usage_entries SET archive_id=?1,payload_json='{}'
                    WHERE watermark=?2 AND archive_id IS NULL AND payload_sha256=?3",
                )?;
                for (mark, digest) in &candidates {
                    ensure!(
                        relocate.execute(params![block, mark, digest])? == 1,
                        "quota archive member changed"
                    );
                }
            }
            ensure!(
                tx.execute(
                    "UPDATE quota_storage SET archived=archived+?1,hot_bytes=hot_bytes-?2,
              archived_bytes=archived_bytes+?3 WHERE id=1",
                    params![candidates.len(), original_bytes, compressed.len()]
                )? == 1,
                "missing quota storage"
            );
            bump_repository_generation(&tx)?;
            tx.commit()?;
            report.archived = candidates.len();
            report.saved_bytes = original_bytes - compressed.len();
        }
    }
    cursor.after = report.more.then_some(after);
    Ok(report)
}
