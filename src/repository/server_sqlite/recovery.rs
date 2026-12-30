//! Derived restart data. Old binaries advance repository_generation but leave
//! these keys alone. Never promote a stale generation on a subsequent write.
use super::*;

pub(super) const PENDING: &str = "SELECT u.rowid FROM meta m
    CROSS JOIN usage_records u ON u.request_id=m.value
    WHERE m.key GLOB 'restart:usage:*' AND m.key>'restart:usage:'||?1
    ORDER BY m.key LIMIT ?2";
pub(super) const MISSING: &str = "SELECT u.rowid FROM meta m
    CROSS JOIN usage_records u ON u.request_id=m.value
    WHERE m.key GLOB 'restart:missing:*' AND m.key>'restart:missing:'||?1
    ORDER BY m.key LIMIT ?2";

pub(super) fn current(c: &Connection) -> anyhow::Result<Option<UsageRecovery>> {
    Ok(c.query_row(
        "SELECT g.value,h.value,a.value,EXISTS(SELECT 1 FROM meta WHERE key GLOB 'restart:usage:*')
         FROM meta g,meta h,meta a WHERE g.key='repository_generation'
         AND g.value=(SELECT value FROM meta WHERE key='restart:generation')
         AND h.key='restart:max' AND a.key='restart:attributed'",
        [],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get(3)?,
            ))
        },
    )
    .optional()?
    .and_then(|(generation, max, attributed, pending)| {
        Some(UsageRecovery {
            generation: Some(generation),
            max_export_sequence: max.parse().ok()?,
            attributed: attributed.parse().ok()?,
            pending,
        })
    }))
}

pub(super) fn invalidate(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute("DELETE FROM meta WHERE key='restart:generation'", [])?;
    Ok(())
}

pub(super) fn track(
    tx: &Transaction<'_>,
    group: &str,
    id: &str,
    present: bool,
) -> anyhow::Result<()> {
    let key = format!("restart:{group}:{id}");
    if present {
        tx.execute(
            "INSERT OR IGNORE INTO meta(key,value) VALUES(?,?)",
            params![key, id],
        )?;
    } else {
        tx.execute("DELETE FROM meta WHERE key=?", [key])?;
    }
    Ok(())
}

// Called before replacing the row. If a replacement can remove the high
// watermark or the last attribution, rebuild instead of guessing at startup.
pub(super) fn before_upsert(tx: &Transaction<'_>, log: &UsageLog) -> anyhow::Result<()> {
    let Some(old) = current(tx)? else {
        return Ok(());
    };
    let seq = log.router_export_sequence;
    let attributed = log.quota_attribution.is_some();
    if (seq < old.max_export_sequence || (old.attributed && !attributed)) && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM usage_records WHERE request_id=?1 AND
         (router_export_sequence>?2 OR (?3 AND json_extract(payload_json,'$.quotaAttribution') IS NOT NULL)))",
        params![log.request_id,seq,!attributed], |r| r.get::<_,bool>(0))? {
        return invalidate(tx);
    }
    if seq > old.max_export_sequence {
        tx.execute(
            "UPDATE meta SET value=? WHERE key='restart:max'",
            [seq.to_string()],
        )?;
    }
    if attributed && !old.attributed {
        tx.execute(
            "UPDATE meta SET value='true' WHERE key='restart:attributed'",
            [],
        )?;
    }
    track(tx, "usage", &log.request_id, log.needs_restart_recovery())?;
    track(
        tx,
        "missing",
        &log.request_id,
        attributed && log.is_user_inference(),
    )
}

pub(super) fn prepare(c: &mut Connection) -> anyhow::Result<UsageRecovery> {
    if let Some(index) = current(c)? {
        return Ok(index);
    }
    // Only the first boot of an old store, a bulk replacement or a rollback
    // writer needs this projection. Archive views retain all these fields.
    crate::infra::startup::advance("usage_watermark", 0);
    let tx = c.transaction()?;
    tx.execute("DELETE FROM meta WHERE key GLOB 'restart:*'", [])?;
    tx.execute(
        "INSERT OR IGNORE INTO meta VALUES('repository_generation','0')",
        [],
    )?;
    let mut max = 0;
    let mut attributed = false;
    {
        let mut q = tx.prepare(
            "SELECT request_id,router_export_sequence,
             json_extract(payload_json,'$.quotaAttribution') IS NOT NULL,
             archive_id IS NULL AND record_kind='user_inference' AND
               (json_extract(payload_json,'$.usageState')='pending'
                OR json_extract(payload_json,'$.outcome')='pending'
                OR json_extract(payload_json,'$.failureKind')='server_restarted') IS TRUE,
             usage_revision,record_kind
             FROM usage_records NOT INDEXED",
        )?;
        let mut covered = tx.prepare(
            "SELECT EXISTS(SELECT 1 FROM quota_usage_entries
            WHERE request_id=?1 AND coalesce(through_revision,usage_revision)>=?2)",
        )?;
        let mut rows = q.query([])?;
        let mut count = 0usize;
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str()?;
            let sequence = match row.get_ref(1)? {
                // JSON integers above i64::MAX project as REAL. Preserve the
                // original u64 so sequence allocation still rejects overflow.
                rusqlite::types::ValueRef::Real(_) => {
                    archive::request(&tx, id)?
                        .context("missing export watermark row")?
                        .router_export_sequence
                }
                _ => row.get::<_, u64>(1)?,
            };
            max = max.max(sequence);
            if row.get::<_, bool>(2)? {
                attributed = true;
                if row.get_ref(5)?.as_str()? != "health_probe"
                    && !covered
                        .query_row(params![id, row.get::<_, u64>(4)?], |r| r.get::<_, bool>(0))?
                {
                    track(&tx, "missing", id, true)?;
                }
            }
            if row.get::<_, bool>(3)?
                && archive::request(&tx, id)?
                    .context("missing recovery row")?
                    .needs_restart_recovery()
            {
                track(&tx, "usage", id, true)?;
            }
            count += 1;
            if count.is_multiple_of(256) {
                crate::infra::startup::advance("usage_watermark", 256);
            }
        }
    }
    crate::infra::startup::advance("quota_watermark", 0);
    tx.progress_handler(
        50_000,
        Some(|| {
            crate::infra::startup::advance("quota_watermark", 50_000);
            false
        }),
    );
    tx.execute("INSERT INTO meta SELECT 'restart:quota:'||q.request_id,q.request_id
        FROM quota_usage_entries q INDEXED BY quota_hot_started WHERE q.archive_id IS NULL
        AND json_extract(q.payload_json,'$.pending')=1 AND NOT EXISTS(
        SELECT 1 FROM quota_usage_entries n WHERE n.request_id=q.request_id AND n.usage_revision>q.usage_revision)", [])?;
    tx.progress_handler(0, None::<fn() -> bool>);
    set_meta(&tx, "restart:max", &max.to_string())?;
    set_meta(&tx, "restart:attributed", &attributed.to_string())?;
    set_meta(
        &tx,
        "restart:generation",
        &usage_generation(&tx)?.context("missing generation")?,
    )?;
    tx.commit()?;
    current(c)?.context("missing restart watermark")
}
