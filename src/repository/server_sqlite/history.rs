use std::sync::{Arc, Mutex};

use super::*;
use crate::domain::usage::history::{ProviderUsageStatistics, UsageHistory, UsageSelection};
use rusqlite::{params_from_iter, types::Value as SqlValue, OptionalExtension};

#[derive(Debug)]
struct SqliteUsageHistory {
    config_dir: PathBuf,
    connection: Option<Arc<Mutex<pool::Database>>>,
    retention_cutoff_ms: u128,
    statistics: Mutex<
        BTreeMap<(crate::domain::providers::model::AppKind, String), ProviderUsageStatistics>,
    >,
}

/// Every durable request detail, independent of the store's recent cache.
pub(super) fn open(config_dir: &Path) -> Arc<dyn UsageHistory> {
    Arc::new(SqliteUsageHistory {
        config_dir: config_dir.into(),
        connection: None,
        retention_cutoff_ms: crate::infra::time::now_ms()
            .saturating_sub(crate::domain::usage::store::USAGE_DETAIL_RETENTION_MS),
        statistics: Mutex::new(BTreeMap::new()),
    })
}

pub(super) fn attach(config_dir: &Path, store: &mut UsageStore) -> anyhow::Result<()> {
    let history = open(config_dir);
    store.warm_recent(
        history.as_ref(),
        crate::domain::usage::store::UsageCacheLimits::current(),
    )?;
    store.history = Some(history);
    Ok(())
}

pub(super) fn decode(payload: &str, digest: &str) -> anyhow::Result<UsageLog> {
    ensure!(
        sha256_hex(payload.as_bytes()) == digest,
        "Usage SQLite payload digest mismatch"
    );
    serde_json::from_str(payload).context("decode durable Usage record")
}

/// ACKs and delivery failures change delivery metadata only. Never feed the same observation back
/// into settlement or advance the export sequence just to publish a receipt.
#[cfg(test)]
pub(crate) fn acknowledge_router_logs(
    dir: &Path,
    revisions: &[(String, u64)],
    at: u128,
) -> anyhow::Result<Vec<(String, u64)>> {
    persist_router_delivery(dir, revisions, at, None)
}

pub(crate) fn persist_router_delivery(
    dir: &Path,
    revisions: &[(String, u64)],
    at: u128,
    error: Option<&str>,
) -> anyhow::Result<Vec<(String, u64)>> {
    assert_committed(dir)?;
    let mut connection = open_database(&database_path(dir), false)?;
    delivery_in_connection(&mut connection, revisions, at, error)
}

#[cfg(test)]
fn acknowledge_in_connection(
    connection: &mut Connection,
    revisions: &[(String, u64)],
    at: u128,
) -> anyhow::Result<Vec<(String, u64)>> {
    delivery_in_connection(connection, revisions, at, None)
}

fn delivery_in_connection(
    connection: &mut Connection,
    revisions: &[(String, u64)],
    at: u128,
    error: Option<&str>,
) -> anyhow::Result<Vec<(String, u64)>> {
    ensure!(revisions.len() <= 32, "oversized Router ACK page");
    let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut applied = Vec::new();
    {
        let mut read=tx.prepare_cached("SELECT payload_json,payload_sha256 FROM usage_records WHERE request_id=?1 AND usage_revision=?2 AND router_last_synced_at_ms IS NULL AND archive_id IS NULL")?;
        let mut write=tx.prepare_cached("UPDATE usage_records SET payload_json=?3,payload_sha256=?4 WHERE request_id=?1 AND usage_revision=?2 AND router_last_synced_at_ms IS NULL AND archive_id IS NULL")?;
        for (id, revision) in revisions {
            let rev = to_sql_u64(*revision)?;
            let Some((payload, digest)) = read
                .query_row(params![id, rev], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .optional()?
            else {
                continue;
            };
            let mut log = decode(&payload, &digest)?;
            ensure!(
                log.request_id == *id
                    && log.usage_revision == *revision
                    && log.router_last_synced_at_ms.is_none(),
                "Router ACK record identity mismatch"
            );
            drop(payload);
            log.record_router_delivery(at, error);
            let json = serde_json::to_string(&log)?;
            ensure!(
                write.execute(params![id, rev, json, sha256_hex(json.as_bytes())])? == 1,
                "Router ACK conditional update failed"
            );
            applied.push((id.clone(), *revision));
        }
    }
    if !applied.is_empty() {
        bump_repository_generation(&tx)?;
    }
    tx.commit()?;
    Ok(applied)
}

impl SqliteUsageHistory {
    // A live reader can outlast the whole detail retention window. Only a
    // transactional snapshot pins the cutoff across multiple projections.
    fn detail_cutoff_ms(&self) -> u128 {
        if self.is_read_snapshot() {
            self.retention_cutoff_ms
        } else {
            crate::infra::time::now_ms()
                .saturating_sub(crate::domain::usage::store::USAGE_DETAIL_RETENTION_MS)
        }
    }

    fn with_connection<T>(
        &self,
        read: impl FnOnce(&Connection) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        if let Some(connection) = &self.connection {
            let connection = connection
                .lock()
                .map_err(|_| anyhow::anyhow!("Usage read snapshot poisoned"))?;
            read(&connection)
        } else {
            let connection = open_database(&database_path(&self.config_dir), true)?;
            read(&connection)
        }
    }

    fn visit_rows(
        &self,
        selection: &UsageSelection,
        mut visitor: impl FnMut(&Connection, &rusqlite::Row<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.with_connection(|connection| {
        let export_page = selection.after_export_sequence.is_some()
            && selection.share_id.is_some()
            && selection.is_health_check == Some(false)
            && selection.data_source.as_deref() == Some("router_share");
        let mut conditions = Vec::new();
        let mut parameters = Vec::<SqlValue>::new();
        let mut add = |sql: &str, value: SqlValue| {
            conditions.push(sql.to_owned());
            parameters.push(value);
        };
        if !selection.include_expired && !selection.pending_router_sync {
            let cutoff = self.detail_cutoff_ms();
            add(
                "created_at_ms >= ?",
                SqlValue::Integer(i64::try_from(cutoff)?),
            );
        }
        if let Some(from) = selection.from_ms {
            add(
                "created_at_ms >= ?",
                SqlValue::Integer(i64::try_from(from)?),
            );
        }
        if let Some(to) = selection.to_ms {
            add("created_at_ms < ?", SqlValue::Integer(i64::try_from(to)?));
        }
        if let Some(app) = selection.app {
            add(
                "app = ?",
                SqlValue::Text(app.as_str().into()),
            );
        }
        if let Some(id) = &selection.provider_id {
            add("provider_id = ?", SqlValue::Text(id.clone()));
        }
        if let Some(id) = &selection.share_id {
            add("share_id = ?", SqlValue::Text(id.clone()));
        }
        if let Some(email) = &selection.user_email {
            add(
                "lower(json_extract(payload_json,'$.userEmail')) = lower(?)",
                SqlValue::Text(email.clone()),
            );
        }
        if let Some(health) = selection.is_health_check {
            add(
                "is_health_check = ?",
                SqlValue::Integer(i64::from(health)),
            );
        }
        if let Some(source) = &selection.data_source {
            add(
                "data_source = ?",
                SqlValue::Text(source.clone()),
            );
        }
        if let Some(fingerprint) = &selection.health_fingerprint {
            add(
                "health_fingerprint = ?",
                SqlValue::Text(fingerprint.clone()),
            );
        }
        if let Some(model) = &selection.requested_model {
            add(
                "requested_model = ?",
                SqlValue::Text(model.clone()),
            );
        }
        if let Some(prefix) = &selection.data_source_prefix {
            add(
                "substr(data_source,1,length(?)) = ?",
                SqlValue::Text(prefix.clone()),
            );
            parameters.push(SqlValue::Text(prefix.clone()));
        }
        if selection.exact_probe_identity {
            for (column, value) in [
                ("share_id", &selection.share_id),
                (
                    "data_source",
                    &selection.data_source,
                ),
                (
                    "health_fingerprint",
                    &selection.health_fingerprint,
                ),
                (
                    "requested_model",
                    &selection.requested_model,
                ),
            ] {
                if value.is_none() {
                    conditions.push(format!("{column} IS NULL"));
                }
            }
        }
        if selection.image_history {
            // Coarse candidate filter before LIMIT. Only the domain resolver
            // decides whether a record contains an actual image operation.
            conditions.push(r#"(json_extract(payload_json,'$.imageCount')>0
                OR json_extract(payload_json,'$.valueResources.codexReceipt.imageCalled')=1
                OR json_extract(payload_json,'$.valueResources.codexReceipt.imageUsageReported')=1
                OR json_extract(payload_json,'$.valueResources.codexReceipt.imageResult') IS NOT NULL
                OR json_extract(payload_json,'$.valueResources.codexReceipt.imageTokens[0]')>0
                OR json_extract(payload_json,'$.valueResources.codexReceipt.imageTokens[1]')>0
                OR json_extract(payload_json,'$.valueResources.quantities."image.output"')>0)"#.into());
        }
        if selection.local_image_tests {
            conditions.push("share_id IS NULL AND json_extract(payload_json,'$.imageSummary.isTest')=1".into());
        }
        if selection.pending_router_sync {
            conditions.push("router_last_synced_at_ms IS NULL AND share_id IS NOT NULL AND is_health_check=0 AND record_kind='user_inference' AND data_source='router_share' AND ((length(request_id) BETWEEN 8 AND 80 AND substr(request_id,1,4)='req_' AND request_id NOT GLOB '*[^A-Za-z0-9_-]*') OR (length(request_id)=36 AND substr(request_id,9,1)='-' AND substr(request_id,14,1)='-' AND substr(request_id,19,1)='-' AND substr(request_id,24,1)='-' AND length(replace(request_id,'-',''))=32 AND request_id NOT GLOB '*[^0-9a-fA-F-]*'))".into());
        }
        if let Some(now) = selection.retry_before_ms {
            conditions.push(
                "router_next_sync_attempt_at_ms <= ?".into(),
            );
            parameters.push(SqlValue::Integer(i64::try_from(now)?));
        }
        if let Some(after) = selection.after_export_sequence {
            conditions.push("router_export_sequence > ? AND record_kind='user_inference'".into());
            parameters.push(SqlValue::Integer(i64::try_from(after)?));
        }
        if export_page {
            // Literal predicates prove the partial-index contract at prepare
            // time, regardless of SQLite's parameter-sensitive planning.
            conditions.push("data_source='router_share' AND is_health_check=0".into());
        }
        let predicate = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let order = if selection.limit.is_some() {
            "DESC"
        } else {
            "ASC"
        };
        let ordering = if selection.pending_router_sync || selection.after_export_sequence.is_some() {
            "router_export_sequence,created_at_ms,request_id".to_owned()
        } else {
            format!("created_at_ms {order},request_id {order}")
        };
        let table = if export_page {
            "usage_records INDEXED BY usage_share_export_idx"
        } else if selection.pending_router_sync {
            "usage_records INDEXED BY usage_pending_export_idx"
        } else {
            "usage_records"
        };
        let columns = archive::usage_columns(connection)?;
        let mut sql = format!(
            "SELECT {columns} FROM {table}{predicate} ORDER BY {ordering}"
        );
        if let Some(limit) = selection.limit {
            sql.push_str(" LIMIT ?");
            parameters.push(SqlValue::Integer(i64::try_from(limit)?));
        }
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(parameters))?;
        while let Some(row) = rows.next()? {
            visitor(connection,row)?;
        }
        Ok(())
        })
    }
}

// In the bundled SQLite, projecting the virtual columns by name can still
// execute json_extract against every payload. Unary + preserves the value
// and storage class, and matches the expressions stored by the covering index.
// In particular, keep the exact latency text for values beyond i64::MAX.
pub(super) const PROVIDER_STATISTICS_SQL: &str = "SELECT created_at_ms,+status_code,+duration_ms_text,NULL,NULL
          FROM usage_records INDEXED BY usage_hot_stats
         WHERE provider_id=?1 AND app=?2 AND is_health_check=0 AND archive_id IS NULL AND created_at_ms>=?3
        UNION ALL
        SELECT created_at_ms,+status_code,+duration_ms_text,NULL,NULL
          FROM usage_records INDEXED BY usage_provider_statistics_idx_v2
         WHERE provider_id=?1 AND app=?2 AND is_health_check=0 AND archive_id IS NOT NULL AND created_at_ms>=?3 AND created_at_ms<?4
        UNION ALL
        SELECT last_ms,NULL,latency_ms,requests,successes FROM usage_archive_hourly
         WHERE provider_id=?1 AND app=?2 AND hour_ms>=?4";

impl UsageHistory for SqliteUsageHistory {
    fn is_read_snapshot(&self) -> bool {
        self.connection.is_some()
    }

    fn report_selection(&self, from: u128, to: u128) -> anyhow::Result<UsageSelection> {
        let (Ok(start), Ok(end)) = (i64::try_from(from), i64::try_from(to)) else {
            return Ok(UsageSelection::default());
        };
        if !self.is_read_snapshot() {
            return Ok(UsageSelection::default());
        }
        self.with_connection(|connection| {
            // A read-only backup from before the index was added still works.
            if !schema::has_start_exceptions_index(connection)? {
                return Ok(UsageSelection::default());
            }
            let (first, last): (Option<i64>, Option<i64>) = connection.query_row(
                "SELECT min(created_at_ms),max(created_at_ms)
                 FROM usage_records INDEXED BY usage_start_exceptions_idx
                 WHERE created_at_ms IS NOT json_extract(payload_json,'$.startedAtMs')
                   AND json_extract(payload_json,'$.startedAtMs') >= ?1
                   AND json_extract(payload_json,'$.startedAtMs') < ?2",
                [start, end],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            // Keep the original stable order and retention predicate, and
            // recheck every decoded row against every individual report.
            Ok(UsageSelection {
                from_ms: Some(first.map_or(start, |n| n.min(start)).max(0) as u128),
                to_ms: last.map_or(Some(to), |n| n.checked_add(1).map(|v| v.max(end) as u128)),
                ..Default::default()
            })
        })
    }

    fn snapshot(&self) -> anyhow::Result<Arc<dyn UsageHistory>> {
        let connection = open_database(&database_path(&self.config_dir), true)?;
        connection.execute_batch("BEGIN DEFERRED;")?;
        connection
            .query_row(
                "SELECT value FROM meta WHERE key='repository_generation'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(Arc::new(Self {
            config_dir: self.config_dir.clone(),
            connection: Some(Arc::new(Mutex::new(connection))),
            retention_cutoff_ms: crate::infra::time::now_ms()
                .saturating_sub(crate::domain::usage::store::USAGE_DETAIL_RETENTION_MS),
            statistics: Mutex::new(BTreeMap::new()),
        }))
    }
    fn visit(
        &self,
        selection: &UsageSelection,
        visitor: &mut dyn FnMut(&UsageLog) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut reader = archive::Reader::default();
        self.visit_rows(selection, |c, row| visitor(&reader.row(c, row, 0)?))
    }

    fn share_quota_usage(&self, selection: &UsageSelection) -> anyhow::Result<(u64, u64)> {
        let mut reader = archive::Reader::default();
        let mut total = (0_u64, 0_u64);
        self.visit_rows(selection, |c, row| {
            let (tokens, requests) = reader.quota(c, row)?;
            total.0 = total.0.saturating_add(tokens);
            total.1 = total.1.saturating_add(requests);
            Ok(())
        })?;
        Ok(total)
    }

    fn provider_statistics(
        &self,
        app: crate::domain::providers::model::AppKind,
        provider_id: &str,
    ) -> anyhow::Result<ProviderUsageStatistics> {
        let key = (app, provider_id.to_string());
        if let Some(stats) = self
            .statistics
            .lock()
            .map_err(|_| anyhow::anyhow!("Usage statistics cache poisoned"))?
            .get(&key)
        {
            return Ok(stats.clone());
        }
        let stats = self.with_connection(|connection| {
            archive::provider_statistics(
                connection,
                provider_id,
                app.as_str(),
                i64::try_from(self.detail_cutoff_ms())?,
            )
        })?;
        // Only transactional read views cache statistics. A live history reader
        // can observe newer revisions and must not keep a stale aggregate.
        if self.connection.is_some() {
            self.statistics
                .lock()
                .map_err(|_| anyhow::anyhow!("Usage statistics cache poisoned"))?
                .insert(key, stats.clone());
        }
        Ok(stats)
    }

    fn request(&self, id: &str) -> anyhow::Result<Option<UsageLog>> {
        self.with_connection(|connection| archive::request(connection, id))
    }
}

/// The rowids are valid only within their selecting transaction. Do not
/// collect a full page of payloads: a single record may already be large.
/// Both callers visit request IDs in order, independently of insertion order.
pub(super) fn recover_usage_batches(
    connection: &mut Connection,
    stage: &str,
    selection: &'static str,
    mut visit: impl FnMut(&Transaction<'_>, UsageLog) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    const BATCH: i64 = 256;
    let mut after = String::new();
    loop {
        let transaction = connection.transaction()?;
        let batch = {
            let mut statement = transaction.prepare(selection)?;
            let rows = statement.query_map(params![after, BATCH], |row| row.get::<_, i64>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        if batch.is_empty() {
            return Ok(());
        }
        let count = batch.len();
        let mut read = transaction.prepare(
            "SELECT payload_json,payload_sha256,archive_id,request_id,share_block FROM usage_records WHERE rowid=?1",
        )?;
        for rowid in batch {
            let (id, log) = {
                let mut rows = read.query([rowid])?;
                let row = rows.next()?.context("missing recovery row")?;
                let log = archive::Reader::default().row(&transaction, row, 0)?;
                (row.get::<_, String>(3)?, log)
            };
            ensure!(
                log.request_id == id && id > after,
                "invalid recovery request ID"
            );
            visit(&transaction, log)?;
            after = id;
        }
        drop(read);
        bump_repository_generation(&transaction)?;
        transaction.commit()?;
        crate::infra::startup::advance(stage, count as u64);
    }
}

/// Recover only affected rows. Each batch commits its Usage revision and exact
/// accounting evidence together and can be resumed after an interrupted boot.
pub(super) fn recover_interrupted(
    config_dir: &Path,
    recovery: &UsageRecovery,
) -> anyhow::Result<()> {
    let mut connection = open_database(&database_path(config_dir), false)?;
    capability_context::review_legacy_incidents(&mut connection)?;
    // The startup directory lock excludes competing Client writers. If a
    // repository generation was missing or changed, take the full path.
    let verified = recovery.is_current(&connection)?;
    if !verified || recovery.attributed {
        quota::reconcile_usage(&mut connection)?;
    }
    if verified && !recovery.pending {
        return quota::recover_pending(&mut connection);
    }
    let now = crate::infra::time::now_ms();
    let mut sequence = next_export_sequence(&connection)?.saturating_sub(1);
    let indexed = recovery::current(&connection)?.is_some();
    recover_usage_batches(
        &mut connection,
        "usage_recovery",
        if indexed {
            recovery::PENDING
        } else {
            "SELECT rowid FROM usage_records
         WHERE request_id>?1 AND record_kind='user_inference'
         AND (json_extract(payload_json,'$.usageState')='pending'
              OR json_extract(payload_json,'$.outcome')='pending'
              OR (json_extract(payload_json,'$.failureKind')='server_restarted'
                  AND json_extract(payload_json,'$.streamStatus') IN ('pending','streaming')))
         ORDER BY request_id LIMIT ?2"
        },
        |transaction, mut log| {
            ensure!(log.is_user_inference(), "invalid pending Usage kind");
            if !log.needs_restart_recovery() {
                return Ok(());
            }
            log.interrupt_for_restart(now);
            log.usage_revision = log
                .usage_revision
                .checked_add(1)
                .context("Usage revision overflow")?;
            sequence = sequence
                .checked_add(1)
                .context("Usage export sequence overflow")?;
            log.router_export_sequence = sequence;
            upsert_usage_row(transaction, &log)?;
            quota::upsert_log(transaction, &log)?;
            value_quota::evidence::capture_log(transaction, &log, None)?;
            capability_context::observe(transaction, &log)?;
            value_quota::settle_usage_log_isolated(transaction, &log)?;
            market_termination::finalize_log_in(transaction, &log)?;
            Ok(())
        },
    )?;
    quota::recover_pending(&mut connection)?;
    Ok(())
}

pub(super) fn next_export_sequence(connection: &Connection) -> anyhow::Result<u64> {
    if let Some(index) = recovery::current(connection)? {
        let max = to_sql_u64(index.max_export_sequence)?;
        return Ok(u64::try_from(
            max.checked_add(1)
                .context("Usage export sequence overflow")?,
        )?);
    }
    let next: i64 = connection.query_row(
        "SELECT coalesce(max(coalesce(router_export_sequence,0)),0)+1 FROM usage_records",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(next)?)
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
