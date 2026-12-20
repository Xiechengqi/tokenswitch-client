//! Optional local continuation cache. SQLite only sees opaque scope hashes,
//! random response IDs, timestamps and authenticated ciphertext.
use super::*;
use rusqlite::{params, Connection};
use std::path::Path;
use zeroize::Zeroizing;

fn derive_key(root: &[u8; 32]) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0; 32]);
    hkdf::Hkdf::<Sha256>::new(Some(b"tokenswitch/grok/storage/v1"), root)
        .expand(b"local-response-key", &mut *key)
        .map_err(|_| anyhow::anyhow!("derive Grok response key"))?;
    Ok(key)
}

fn storage_error() -> ProxyError {
    ProxyError::bad_gateway("Grok local response persistence failed")
}

impl Resources {
    pub(crate) fn configured(dir: &Path, root: &[u8; 32]) -> anyhow::Result<Self> {
        if std::env::var("TOKENSWITCH_GROK_PERSIST_RESPONSES").as_deref() != Ok("1") {
            return Ok(Self::default());
        }
        Self::open_database(dir, root)
    }

    pub(crate) fn is_durable(&self) -> bool {
        self.durable.is_some()
    }

    pub(crate) fn rotate(&self, root: &[u8; 32]) -> anyhow::Result<()> {
        if let Some(db) = &self.durable {
            let _guard = db.lock().unwrap();
            let next = derive_key(root)?;
            let mut key = self.key.write().unwrap();
            if *key != next {
                *key = next;
                self.entries.lock().unwrap().clear();
            }
        }
        Ok(())
    }

    fn open_database(dir: &Path, root: &[u8; 32]) -> anyhow::Result<Self> {
        let mut db = Connection::open(dir.join("grok-responses.sqlite3"))?;
        db.execute_batch(
            "PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS responses (
              scope BLOB NOT NULL, id TEXT NOT NULL, created INTEGER NOT NULL,
              encrypted BLOB NOT NULL, PRIMARY KEY(scope,id)
            ) WITHOUT ROWID;",
        )?;
        let mut entries = BTreeMap::new();
        let mut total = 0;
        let current = now();
        {
            let mut statement = db.prepare(
                "SELECT scope,id,created,encrypted FROM responses
                WHERE created > ?1 AND created <= ?2 AND length(scope)=32 AND length(id)<=64
                AND length(encrypted) BETWEEN 48 AND ?3 ORDER BY created DESC LIMIT ?4",
            )?;
            let mut rows = statement.query(params![
                current.saturating_sub(TTL.as_millis() as u64),
                current,
                MAX_ENTRY + 40,
                MAX_ENTRIES
            ])?;
            while let Some(row) = rows.next()? {
                let scope: Scope = row.get(0)?;
                let id: String = row.get(1)?;
                if !is_local_id(&id) {
                    continue;
                }
                let created_ms: u64 = row.get(2)?;
                let Some(created) =
                    Instant::now().checked_sub(Duration::from_millis(current - created_ms))
                else {
                    continue;
                };
                let bytes = row.get_ref(3)?.as_blob()?;
                if total + bytes.len() > MAX_STORE {
                    continue;
                }
                let Some(memory) = process_resident_memory().reserve(bytes.len() + 512) else {
                    continue;
                };
                total += bytes.len();
                entries.insert(
                    (scope, id),
                    Arc::new(Entry {
                        encrypted: bytes.to_vec(),
                        created,
                        created_ms,
                        _memory: memory,
                    }),
                );
            }
        }
        Self::sync_entries(&mut db, &entries)?;
        Ok(Self {
            key: derive_key(root)?.into(),
            entries: Mutex::new(entries),
            durable: Some(Mutex::new(db)),
        })
    }

    fn sync_entries(
        db: &mut Connection,
        entries: &BTreeMap<(Scope, String), Arc<Entry>>,
    ) -> rusqlite::Result<()> {
        let tx = db.transaction()?;
        let mut saved = std::collections::BTreeSet::new();
        {
            let mut statement = tx.prepare("SELECT scope,id FROM responses")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                saved.insert((row.get::<_, Scope>(0)?, row.get::<_, String>(1)?));
            }
        }
        for (scope, id) in saved.iter().filter(|key| !entries.contains_key(*key)) {
            tx.execute(
                "DELETE FROM responses WHERE scope=?1 AND id=?2",
                params![scope, id],
            )?;
        }
        // IDs are random and immutable. No full-cache blob rewrite per turn.
        for (key, entry) in entries {
            if !saved.contains(key) {
                tx.execute(
                    "INSERT INTO responses(scope,id,created,encrypted) VALUES(?1,?2,?3,?4)",
                    params![key.0, key.1, entry.created_ms, entry.encrypted],
                )?;
            }
        }
        tx.commit()
    }

    pub(super) async fn checkpoint(
        self: &Arc<Self>,
        scope: Scope,
        id: String,
        entry: Arc<Entry>,
    ) -> Result<(), ProxyError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            // Serialize first, then snapshot. Older tasks cannot resurrect a
            // deleted response. No SQLite I/O runs under the hot cache lock.
            let mut db = store.durable.as_ref().unwrap().lock().unwrap();
            let mut snapshot = store.entries.lock().unwrap().clone();
            Self::insert(&mut snapshot, (scope, id), entry)?;
            Self::sync_entries(&mut db, &snapshot).map_err(|_| storage_error())?;
            *store.entries.lock().unwrap() = snapshot;
            Ok(())
        })
        .await
        .map_err(|_| storage_error())?
    }

    pub(in crate::proxy) async fn lookup_resource(
        self: &Arc<Self>,
        scope: Scope,
        id: &str,
        delete: bool,
    ) -> Result<Value, ProxyError> {
        if !delete || !self.is_durable() {
            return self.lookup(scope, id, delete);
        }
        // Delete durably before acknowledging or evicting from memory. On
        // database failure the caller can retry the delete with the same ID.
        self.lookup(scope, id, false)?;
        let store = self.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let db = store.durable.as_ref().unwrap().lock().unwrap();
            db.execute(
                "DELETE FROM responses WHERE scope=?1 AND id=?2",
                params![scope, id],
            )
            .map_err(|_| storage_error())?;
            store.lookup(scope, &id, true)
        })
        .await
        .map_err(|_| storage_error())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn grok_encrypted_restart_scope_ttl_and_delete() {
        let dir = std::env::temp_dir().join(format!("grok-resources-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |key| Arc::new(Resources::open_database(&dir, &[key; 32]).unwrap());
        let store = open(3);
        let scope = [7; 32];
        let doc = json!({"response":{"output_text":"sensitive-grok-marker"}});
        let id = "resp_tsgr_test";
        let entry = store.entry(scope, id, &doc).unwrap();
        store.checkpoint(scope, id.into(), entry).await.unwrap();
        drop(store);
        let raw = std::fs::read(dir.join("grok-responses.sqlite3")).unwrap();
        assert!(!raw
            .windows(b"sensitive-grok-marker".len())
            .any(|w| w == b"sensitive-grok-marker"));
        assert!(open(0).lookup(scope, id, false).is_err());
        let store = open(3);
        assert_eq!(store.lookup(scope, id, false).unwrap(), doc["response"]);
        assert!(store.lookup_resource([8; 32], id, true).await.is_err());
        store.lookup_resource(scope, id, true).await.unwrap();
        drop(store);
        let store = open(3);
        assert!(store.lookup(scope, id, false).is_err());
        let entry = store.entry(scope, id, &doc).unwrap();
        store.checkpoint(scope, id.into(), entry).await.unwrap();
        store
            .durable
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .execute("UPDATE responses SET created=0", [])
            .unwrap();
        drop(store);
        assert!(open(3).lookup(scope, id, false).is_err());
        let store = open(3);
        let write = prepare(
            &store,
            scope,
            &mut json!({"input":"test","store":true}),
            false,
        )
        .unwrap()
        .unwrap();
        write
            .finish(json!({"status":"completed","output":[]}))
            .unwrap();
        assert!(store.lookup(scope, &write.id, false).is_err());
        store
            .durable
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .execute_batch("PRAGMA query_only=ON")
            .unwrap();
        assert!(write.checkpoint().await.is_err());
        assert!(store.lookup(scope, &write.id, false).is_err());
        drop(write);
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
