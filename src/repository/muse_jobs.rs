//! Durable, owner-scoped paid-generation reservations. No credentials or prompts are stored.
use anyhow::{ensure, Context};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::{path::PathBuf, sync::LazyLock};
use uuid::Uuid;

static PROCESS: LazyLock<String> = LazyLock::new(|| Uuid::new_v4().to_string());
const RETENTION: i64 = 24 * 60 * 60 * 1000;
#[derive(Clone)]
pub(crate) struct Jobs(pub PathBuf);
#[derive(Clone)]
pub(crate) struct Job {
    pub id: String,
    pub status: String,
    pub thread: Option<String>,
    pub kind: String,
}
impl Jobs {
    async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let path = self.0.join("muse-media.sqlite");
        tokio::task::spawn_blocking(move || {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(&path)?;
            let mut connection = Connection::open(path)?;
            connection.busy_timeout(std::time::Duration::from_secs(5))?;
            connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS jobs (
                    id TEXT PRIMARY KEY, owner TEXT NOT NULL, idem TEXT NOT NULL, digest TEXT NOT NULL,
                    kind TEXT NOT NULL, status TEXT NOT NULL, process TEXT, thread TEXT, mime TEXT,
                    data BLOB, created INTEGER NOT NULL, UNIQUE(owner,idem)
                );
                CREATE INDEX IF NOT EXISTS expires ON jobs(created)"
            )?;
            connection.execute("DELETE FROM jobs WHERE created < ?1", [crate::infra::time::now_ms() as i64 - RETENTION])?;
            f(&mut connection)
        }).await?
    }
    pub async fn reserve(
        &self,
        owner: String,
        key: String,
        digest: String,
        kind: String,
    ) -> anyhow::Result<(Job, bool)> {
        self.with(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let found = tx.query_row(
                "SELECT id,status,thread,kind,digest FROM jobs WHERE owner=? AND idem=?",
                params![owner, key],
                |row| Ok((
                    Job { id: row.get(0)?, status: row.get(1)?, thread: row.get(2)?, kind: row.get(3)? },
                    row.get::<_, String>(4)?
                )),
            ).optional()?;
            if let Some((job, saved_digest)) = found {
                ensure!(digest == saved_digest, "idempotency_conflict");
                return Ok((job, false));
            }
            let count: i64 = tx.query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))?;
            ensure!(count < 512, "media_capacity");
            let job = Job { id: Uuid::new_v4().to_string(), status: "in_progress".into(), thread: None, kind };
            tx.execute(
                "INSERT INTO jobs (id,owner,idem,digest,kind,status,process,created) VALUES (?,?,?,?,?,?,?,?)",
                params![job.id, owner, key, digest, job.kind, job.status, *PROCESS, crate::infra::time::now_ms() as i64],
            )?;
            tx.commit()?;
            Ok((job, true))
        }).await
    }
    pub async fn get(
        &self,
        owner: String,
        id: String,
        resume: bool,
    ) -> anyhow::Result<Option<(Job, bool)>> {
        self.with(move |c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let row = tx
                .query_row(
                    "SELECT status,thread,kind,process FROM jobs WHERE id=? AND owner=?",
                    params![id, owner],
                    |r| {
                        Ok((
                            Job {
                                id: id.clone(),
                                status: r.get(0)?,
                                thread: r.get(1)?,
                                kind: r.get(2)?,
                            },
                            r.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()?;
            let Some((mut job, process)) = row else {
                return Ok(None);
            };
            let claimed = job.status == "in_progress"
                && process != *PROCESS
                && job.thread.is_some()
                && resume;
            if claimed {
                tx.execute(
                    "UPDATE jobs SET process=? WHERE id=?",
                    params![*PROCESS, id],
                )?;
            } else if job.status == "in_progress" && process != *PROCESS && job.thread.is_none() {
                job.status = "interrupted".into();
                tx.execute("UPDATE jobs SET status='interrupted' WHERE id=?", [id])?;
            }
            tx.commit()?;
            Ok(Some((job, claimed)))
        })
        .await
    }
    pub async fn checkpoint(&self, id: String, thread: String) -> anyhow::Result<bool> {
        self.with(move |c| {
            Ok(c.execute(
                "UPDATE jobs SET thread=? WHERE id=? AND status='in_progress' AND process=?",
                params![thread, id, *PROCESS],
            )? == 1)
        })
        .await
    }

    pub async fn release_resume(&self, id: String) -> anyhow::Result<()> {
        self.with(move |c| {
            c.execute("UPDATE jobs SET process='' WHERE id=? AND status='in_progress' AND process=? AND thread IS NOT NULL", params![id,*PROCESS])?;
            Ok(())
        }).await
    }
    /// Called only if admission failed before the browser could receive a command.
    pub async fn discard_unsubmitted(&self, id: String) -> anyhow::Result<()> {
        self.with(move |connection| {
            connection.execute(
                "DELETE FROM jobs WHERE id=? AND process=? AND status='in_progress' AND thread IS NULL",
                params![id, *PROCESS],
            )?;
            Ok(())
        }).await
    }

    pub async fn finish(
        &self,
        id: String,
        result: Option<(String, Vec<u8>)>,
    ) -> anyhow::Result<String> {
        self.with(move |connection| {
            let (status, mime, data) = match result {
                Some((mime, data)) => ("completed", Some(mime), Some(data)),
                None => ("interrupted", None, None),
            };
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE jobs SET status=?,mime=?,data=? WHERE id=? AND status='in_progress' AND process=?",
                params![status, mime, data, id, *PROCESS],
            )?;
            let recorded = tx.query_row("SELECT status FROM jobs WHERE id=?", [id], |row| row.get(0))?;
            tx.commit()?;
            Ok(recorded)
        }).await
    }

    pub async fn active(&self, id: String) -> anyhow::Result<bool> {
        self.with(move |connection| {
            Ok(connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE id=? AND status='in_progress' AND process=?)",
                params![id, *PROCESS], |row| row.get(0),
            )?)
        }).await
    }

    pub async fn cancel(&self, owner: String, id: String) -> anyhow::Result<bool> {
        self.with(move |connection| {
            let changed = connection.execute(
                "UPDATE jobs SET status='cancelled',data=NULL WHERE id=? AND owner=? AND status='in_progress'",
                params![id, owner],
            )?;
            Ok(changed == 1)
        }).await
    }

    pub async fn content(
        &self,
        owner: String,
        id: String,
    ) -> anyhow::Result<Option<(String, Vec<u8>)>> {
        self.with(move |c| {
            c.query_row(
                "SELECT mime,data FROM jobs WHERE id=? AND owner=? AND status='completed'",
                params![id, owner],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .context("read Muse result")
        })
        .await
    }
}
