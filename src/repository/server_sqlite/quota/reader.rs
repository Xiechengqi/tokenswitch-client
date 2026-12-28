//! All quota readers resolve the same immutable bytes, including backup
//! validation, historical baselines, repair, and late observations.
use super::*;

pub(super) const COLUMNS: &str =
    "payload_json,payload_sha256,archive_id,through_revision,through_sha256";
const LEGACY: &str = "payload_json,payload_sha256,NULL,NULL,NULL";
pub(super) const MAX_BYTES: usize = 128 * 1024;
pub(super) const MAX_ROWS: usize = 256;

pub(super) fn columns(modern: bool) -> &'static str {
    if modern {
        COLUMNS
    } else {
        LEGACY
    }
}

pub(super) fn progress_digest(digest: &str, revision: u64) -> String {
    sha256_hex(format!("{digest}:{revision}").as_bytes())
}

struct Block {
    id: i64,
    entries: BTreeMap<String, String>,
}

impl Block {
    fn load(c: &Connection, id: i64) -> anyhow::Result<Self> {
        let (blob, size, count, sha): (Vec<u8>, usize, usize, String) = c
            .prepare_cached(
                "SELECT data,raw_bytes,members,raw_sha256 FROM quota_archive_blocks
             WHERE id=?1 AND length(data) BETWEEN 1 AND ?2",
            )?
            .query_row(params![id, MAX_BYTES], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        ensure!(
            (1..=MAX_BYTES).contains(&size) && (1..=MAX_ROWS).contains(&count),
            "invalid quota archive size"
        );
        let bytes = zstd::bulk::decompress(&blob, size)?;
        ensure!(
            bytes.len() == size && sha256_hex(&bytes) == sha,
            "quota archive digest mismatch"
        );
        let mut entries = BTreeMap::new();
        let mut rest = bytes.as_slice();
        for _ in 0..count {
            let (prefix, data) = rest
                .split_at_checked(4)
                .context("truncated quota archive")?;
            let (raw, tail) = data
                .split_at_checked(u32::from_le_bytes(prefix.try_into()?) as usize)
                .context("truncated quota member")?;
            ensure!(
                entries
                    .insert(sha256_hex(raw), std::str::from_utf8(raw)?.to_owned())
                    .is_none(),
                "duplicate quota archive member"
            );
            rest = tail;
        }
        ensure!(rest.is_empty(), "trailing quota archive bytes");
        Ok(Self { id, entries })
    }
}

#[derive(Default)]
pub(in crate::repository::server_sqlite) struct Reader {
    block: Option<Block>,
}

impl Reader {
    pub(super) fn row(
        &mut self,
        c: &Connection,
        r: &rusqlite::Row<'_>,
        i: usize,
    ) -> anyhow::Result<QuotaUsageEntry> {
        let view = r.get_ref(i)?.as_str()?;
        let sha = r.get_ref(i + 1)?.as_str()?;
        let payload = if let Some(id) = r.get::<_, Option<i64>>(i + 2)? {
            ensure!(view == "{}", "invalid quota archive stub");
            if self.block.as_ref().is_none_or(|b| b.id != id) {
                self.block = Some(Block::load(c, id)?);
            }
            self.block
                .as_ref()
                .and_then(|b| b.entries.get(sha))
                .context("missing quota archive member")?
                .as_str()
        } else {
            ensure!(
                sha256_hex(view.as_bytes()) == sha,
                "quota usage digest mismatch"
            );
            view
        };
        let mut entry: QuotaUsageEntry = serde_json::from_str(payload)?;
        ensure!(
            entry.through_revision.is_none(),
            "unexpected quota revision alias"
        );
        let through = r.get::<_, Option<u64>>(i + 3)?;
        ensure!(
            through.is_none_or(|v| v > entry.usage_revision)
                && through.map(|v| progress_digest(sha, v)) == r.get::<_, Option<String>>(i + 4)?,
            "quota revision alias mismatch"
        );
        entry.through_revision = through;
        Ok(entry)
    }
}

pub(in crate::repository::server_sqlite) fn latest(
    c: &Connection,
    request: &str,
    modern: bool,
) -> anyhow::Result<Option<QuotaUsageEntry>> {
    Reader::default().latest(c, request, modern)
}

impl Reader {
    pub(super) fn latest(
        &mut self,
        c: &Connection,
        request: &str,
        modern: bool,
    ) -> anyhow::Result<Option<QuotaUsageEntry>> {
        let mut q=c.prepare_cached(&format!("SELECT {},usage_revision,watermark FROM quota_usage_entries WHERE request_id=?1 ORDER BY usage_revision DESC LIMIT 1",columns(modern)))?;
        let mut rows = q.query([request])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let entry = self.row(c, row, 0)?;
        ensure!(
            entry.request_id == request
                && entry.usage_revision == row.get::<_, u64>(5)?
                && entry.watermark == row.get::<_, u64>(6)?,
            "quota identity mismatch"
        );
        Ok(Some(entry))
    }
}
