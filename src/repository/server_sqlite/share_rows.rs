//! Share rows and the complete rollback/reconciliation snapshot commit together.
use super::*;

pub(super) struct Snapshot {
    bytes: Vec<u8>,
    rows: BTreeMap<String, (String, String)>,
}

impl Snapshot {
    pub fn encode(store: &ShareStore) -> anyhow::Result<Self> {
        // Keep the exact JSON ordering and number conversion of the shadow importer.
        #[derive(Deserialize)]
        struct Payload {
            shares: Vec<Value>,
        }
        let bytes = serde_json::to_vec_pretty(store).context("encode Share SQLite payload")?;
        let payload: Payload = serde_json::from_slice(&bytes)?;
        let mut rows = BTreeMap::new();
        for (share, value) in store.shares.iter().zip(payload.shares) {
            let json = serde_json::to_string(&value)?;
            let digest = sha256_hex(json.as_bytes());
            rows.insert(share.id.clone(), (json, digest));
        }
        Ok(Self { bytes, rows })
    }

    pub fn unchanged(&self, db: &Connection, store: &ShareStore) -> anyhow::Result<bool> {
        // A DEFERRED read never takes the writer lock. On a miss the IMMEDIATE
        // transaction below re-reads revisions and digests before any edits.
        let tx = db.unchecked_transaction()?;
        if !tx
            .prepare_cached(
                "SELECT 1 FROM legacy_blobs WHERE relative_path='shares.json' AND payload=?1",
            )?
            .exists([&self.bytes])?
        {
            return Ok(false);
        }
        let previous = validate_share_revision_transition(&tx, store)?;
        Ok(previous.len() == self.rows.len()
            && self
                .rows
                .iter()
                .all(|(id, (_, digest))| previous.get(id) == Some(digest)))
    }

    pub fn apply(
        &self,
        tx: &Transaction<'_>,
        store: &ShareStore,
        mut previous: BTreeMap<String, String>,
    ) -> anyhow::Result<()> {
        for receipt in store.counters.pending() {
            counters::acknowledge(tx, receipt)?;
        }
        for share in &store.shares {
            let (payload_json, digest) = &self.rows[&share.id];
            if previous.remove(&share.id).as_ref() == Some(digest) {
                continue;
            }
            if !share.market_requests.is_empty() {
                market_termination::archive_shares(tx, [share])?;
            }
            tx.execute("DELETE FROM share_bindings WHERE share_id=?1", [&share.id])?;
            tx.prepare_cached(
                "INSERT INTO shares(share_id,app,provider_id,provider_type,config_revision,payload_json,payload_sha256)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(share_id) DO UPDATE SET app=excluded.app,provider_id=excluded.provider_id,
                 provider_type=excluded.provider_type,config_revision=excluded.config_revision,
                 payload_json=excluded.payload_json,payload_sha256=excluded.payload_sha256")?
                .execute(params![share.id, share.app.as_str(), share.provider_id, share.provider_type.as_str(),
                    to_sql_u64(share.config_revision)?, payload_json, digest])?;
            let mut bindings = BTreeMap::new();
            bindings.insert(
                share.app.as_str(),
                (share.provider_id.as_str(), share.provider_type.as_str()),
            );
            for binding in &share.bindings {
                bindings.insert(
                    binding.app.as_str(),
                    (binding.provider_id.as_str(), binding.provider_type.as_str()),
                );
            }
            for (app, (provider_id, provider_type)) in bindings {
                tx.execute(
                "INSERT INTO share_bindings(share_id,app,provider_id,provider_type) VALUES(?1,?2,?3,?4)",
                params![share.id, app, provider_id, provider_type],
            )?;
            }
        }
        for id in previous.keys() {
            // The share_bindings foreign key cascades on delete.
            tx.execute("DELETE FROM shares WHERE share_id=?1", [id])?;
        }
        upsert_legacy_blob(tx, "shares.json", &self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn contents(db: &Connection) -> anyhow::Result<Vec<Vec<rusqlite::types::Value>>> {
        let mut rows = Vec::new();
        for table in ["shares", "share_bindings"] {
            let mut stmt = db.prepare(&format!("SELECT * FROM {table} ORDER BY share_id,app"))?;
            let columns = stmt.column_count();
            for row in stmt.query_map([], |r| (0..columns).map(|i| r.get(i)).collect())? {
                rows.push(row?);
            }
        }
        Ok(rows)
    }

    #[test]
    fn incremental_shares_match_full_import_and_noop_needs_no_writer() -> anyhow::Result<()> {
        let dir = super::super::tests::temp_dir("share-rows");
        let empty = ShareStore::default();
        let base = ShadowImportInput {
            providers: &ProviderStore::default(),
            accounts: &AccountStore::default(),
            shares: &empty,
            usage: &UsageStore::default(),
        };
        refresh_shadow(&dir, ShadowImportInput { ..base })?;
        activate_authority(&dir)?;
        let mut db = open_unpooled(&database_path(&dir), false)?;
        let mut reference = Connection::open_in_memory()?;
        initialize_schema(&reference)?;
        for c in [&db, &reference] {
            c.execute_batch(
                "INSERT INTO providers VALUES('codex','p','codex',1,1,'{}','fixture'),
                ('codex','q','codex',1,1,'{}','fixture')",
            )?;
        }
        let mut store: ShareStore = serde_json::from_value(json!({"shares":[
            {"id":"a","app":"codex","providerId":"p","providerType":"codex"},
            {"id":"b","app":"codex","providerId":"p","providerType":"codex"}
        ]}))?;
        let mut compare = |store: &ShareStore| -> anyhow::Result<()> {
            persist_shares(&dir, store)?;
            store.save(&dir)?;
            let tx = reference.transaction()?;
            tx.execute_batch("DELETE FROM share_bindings; DELETE FROM shares;")?;
            import_domain_rows(
                &tx,
                &dir,
                &ShadowImportInput {
                    shares: store,
                    ..base
                },
            )?;
            tx.commit()?;
            assert_eq!(contents(&db)?, contents(&reference)?);
            assert_eq!(
                db.query_row(
                    "SELECT payload FROM legacy_blobs WHERE relative_path='shares.json'",
                    [],
                    |r| r.get::<_, Vec<u8>>(0)
                )?,
                serde_json::to_vec_pretty(store)?
            );
            Ok(())
        };
        compare(&store)?;
        db.execute_batch(
            "CREATE TRIGGER untouched BEFORE UPDATE ON shares WHEN OLD.share_id='b'
            BEGIN SELECT RAISE(ABORT,'unrelated Share touched'); END",
        )?;
        store.shares[0].bindings.push(serde_json::from_value(
            json!({"app":"codex","providerId":"q","providerType":"codex"}),
        )?);
        store.shares[0].config_revision += 1;
        compare(&store)?;
        store.shares[0].requests_count += 1;
        store.shares[0].tokens_used += 12;
        compare(&store)?;
        store.delete("b").unwrap();
        compare(&store)?;
        let lock = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let before = usage_generation(&lock)?;
        persist_shares(&dir, &store)?;
        assert_eq!(usage_generation(&lock)?, before);
        lock.rollback()?;
        drop(db);
        remove_migrated_test_dir(&dir)
    }
}
