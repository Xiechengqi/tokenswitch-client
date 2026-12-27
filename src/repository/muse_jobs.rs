//! Durable, owner-scoped paid-generation reservations. No credentials or prompts are stored.
use crate::domain::usage::store::UsageLog;
use anyhow::{ensure, Context};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::{path::PathBuf, sync::LazyLock};
use uuid::Uuid;

static PROCESS: LazyLock<String> = LazyLock::new(|| Uuid::new_v4().to_string());
const MAX_RECOVERIES: i64 = 3;
const RECOVERY_BUDGET_MS: i64 = 30 * 60 * 1000;
const VIDEO_WAIT_MS: i64 = 60_000;
const RETENTION: i64 = 24 * 60 * 60 * 1000;
#[derive(Clone)]
pub(crate) struct Jobs(pub PathBuf);
#[derive(Clone)]
pub(crate) struct Job {
    pub id: String,
    pub status: String,
    pub thread: Option<String>,
    pub kind: String,
    pub baseline: Option<Value>,
    pub legacy: bool,
    pub stopped: bool,
    pub error: Option<String>,
    pub retry_after: u64,
    pub recoveries: i64,
    pub duration_missing: bool,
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
                "PRAGMA foreign_keys=ON;
                CREATE TABLE IF NOT EXISTS jobs (
                    id TEXT PRIMARY KEY, owner TEXT NOT NULL, idem TEXT NOT NULL, digest TEXT NOT NULL,
                    kind TEXT NOT NULL, status TEXT NOT NULL, process TEXT, thread TEXT, mime TEXT,
                    data BLOB, created INTEGER NOT NULL, UNIQUE(owner,idem)
                );
                CREATE INDEX IF NOT EXISTS expires ON jobs(created);
                CREATE TABLE IF NOT EXISTS submission (
                   id TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
                   phase TEXT NOT NULL, baseline TEXT, original TEXT, duration INTEGER,
                   settled INTEGER NOT NULL DEFAULT 0, stopped INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE IF NOT EXISTS recovery (
                   id TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
                   account TEXT, reason TEXT, next_ms INTEGER NOT NULL DEFAULT 0,
                   attempts INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS video_wait ON recovery(account,reason,next_ms)"
            )?;
            // Never prune an unacknowledged terminal receipt. Legacy rows have no billing context.
            let cutoff = crate::infra::time::now_ms() as i64 - RETENTION;
            connection.execute("UPDATE jobs SET status='interrupted' WHERE created < ?1 AND status='in_progress'
                AND id IN (SELECT id FROM submission WHERE original IS NOT NULL AND settled=0)", [cutoff])?;
            connection.execute("DELETE FROM jobs WHERE created < ?1 AND NOT EXISTS(SELECT 1 FROM submission s WHERE s.id=jobs.id AND s.original IS NOT NULL AND s.settled=0)", [cutoff])?;
            // Submitted work is never re-sent. An unacknowledged reservation can safely
            // release its idempotency key while keeping its original billing receipt.
            connection.execute("UPDATE jobs SET status='failed',idem=char(0)||id WHERE process<>? AND status='in_progress' AND id IN (SELECT id FROM submission WHERE phase='reserved' AND original IS NOT NULL)",[&*PROCESS])?;
            connection.execute("DELETE FROM jobs WHERE process<>? AND status='in_progress' AND id IN (SELECT id FROM submission WHERE phase='reserved' AND original IS NULL)",[&*PROCESS])?;
            f(&mut connection)
        }).await?
    }
    pub async fn reserve(
        &self,
        owner: String,
        key: String,
        digest: String,
        omitted_model_digest: Option<String>,
        kind: String,
        account: String,
    ) -> anyhow::Result<(Job, bool)> {
        self.with(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let found = tx.query_row(
                "SELECT id,status,thread,kind,digest FROM jobs WHERE owner=? AND idem=?",
                params![owner, key],
                |row| Ok((
                    Job { error:None,retry_after:0,recoveries:0,duration_missing:false, baseline:None,legacy:false,stopped:false,id: row.get(0)?, status: row.get(1)?, thread: row.get(2)?, kind: row.get(3)? },
                    row.get::<_, String>(4)?
                )),
            ).optional()?;
            if let Some((job, saved_digest)) = found {
                ensure!(digest == saved_digest || omitted_model_digest.as_ref()==Some(&saved_digest), "idempotency_conflict");
                return Ok((job, false));
            }
            if kind=="video" {
                let until:i64=tx.query_row("SELECT coalesce(max(next_ms),0) FROM recovery
                    WHERE account=? AND reason='muse_media_quota_exhausted'",[&account],|r|r.get(0))?;
                let delay=until.saturating_sub(crate::infra::time::now_ms() as i64);
                ensure!(delay<=0,"video_wait:{}",(delay.min(VIDEO_WAIT_MS)+999)/1000);
            }
            let count: i64 = tx.query_row("SELECT count(*) FROM jobs", [], |row| row.get(0))?;
            if count >= 512 {
                // Only evict a reconciled, never-submitted failure. Preserve
                // all delivered media and every outstanding receipt.
                let removed = tx.execute("DELETE FROM jobs WHERE id=(
                    SELECT j.id FROM jobs j JOIN submission s ON j.id=s.id
                    WHERE j.status='failed' AND s.phase='reserved' AND s.settled=1
                    ORDER BY j.created LIMIT 1)", [])?;
                ensure!(removed == 1, "media_capacity");
            }
            let job = Job {error:None,retry_after:0,recoveries:0,duration_missing:false,baseline:None,legacy:false,stopped:false, id: Uuid::new_v4().to_string(), status: "in_progress".into(), thread: None, kind };
            tx.execute(
                "INSERT INTO jobs (id,owner,idem,digest,kind,status,process,created) VALUES (?,?,?,?,?,?,?,?)",
                params![job.id, owner, key, digest, job.kind, job.status, *PROCESS, crate::infra::time::now_ms() as i64],
            )?;
            tx.execute("INSERT INTO submission(id,phase) VALUES(?,'reserved')",[&job.id])?;
            tx.execute("INSERT INTO recovery(id,account) VALUES(?,?)",params![job.id,if job.kind=="video"{Some(account)}else{None}])?;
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
            let now=crate::infra::time::now_ms() as i64;
            let row = tx
                .query_row(
                    "SELECT status,thread,kind,process,s.baseline,s.original IS NULL,coalesce(s.stopped,0),
                       r.reason,coalesce(r.next_ms,0),coalesce(r.attempts,0),j.created,s.duration IS NULL
                     FROM jobs j LEFT JOIN submission s ON s.id=j.id LEFT JOIN recovery r ON r.id=j.id WHERE j.id=? AND owner=?",
                    params![id, owner],
                    |r| {
                        Ok((
                            Job {
                                id: id.clone(),
                                status: r.get(0)?,
                                thread: r.get(1)?,
                                kind: r.get(2)?,
                                baseline:r.get::<_,Option<String>>(4)?.and_then(|v|serde_json::from_str(&v).ok()),
                                legacy:r.get(5)?,stopped:r.get(6)?,
                                error:r.get(7)?,retry_after:(r.get::<_,i64>(8)?.saturating_sub(now).max(0) as u64).div_ceil(1000),
                                recoveries:r.get(9)?,duration_missing:r.get(11)?,
                            },
                            r.get::<_, String>(3)?, r.get::<_,i64>(10)?,
                        ))
                    },
                )
                .optional()?;
            let Some((mut job, process, created)) = row else {
                return Ok(None);
            };
            if job.status=="interrupted" {
                job.error=Some("muse_media_outcome_unknown".into());
                job.retry_after=0;
            }
            let abandoned=job.status=="in_progress" && process != *PROCESS;
            let expired=now.saturating_sub(created)>=RECOVERY_BUDGET_MS || job.recoveries>=MAX_RECOVERIES;
            let claimed=abandoned && !expired && job.thread.is_some() && job.retry_after==0 && resume;
            if claimed {
                tx.execute("UPDATE jobs SET process=? WHERE id=?",params![*PROCESS,id])?;
                tx.execute("INSERT INTO recovery(id,attempts) VALUES(?,1) ON CONFLICT(id) DO UPDATE SET
                    attempts=attempts+1,reason=NULL,next_ms=0",[&id])?;
                job.recoveries+=1;
                job.error=None;
            } else if abandoned && (job.thread.is_none() || expired) {
                job.status="interrupted".into();
                job.error=Some("muse_media_outcome_unknown".into());
                job.retry_after=0;
                tx.execute("UPDATE jobs SET status='interrupted' WHERE id=?", [&id])?;
                tx.execute("UPDATE recovery SET reason='muse_media_outcome_unknown',next_ms=0 WHERE id=?",[id])?;
            }
            tx.commit()?;
            Ok(Some((job, claimed)))
        })
        .await
    }
    pub async fn bind(&self, id: String, log: UsageLog) -> anyhow::Result<()> {
        self.with(move|c|{
            ensure!(log.media_task_id.as_deref()==Some(id.as_str()),"invalid Muse attempt");
            let json=serde_json::to_string(&log)?;
            ensure!(c.execute("UPDATE submission SET original=? WHERE id=? AND phase='reserved' AND original IS NULL",params![json,id])?==1,"invalid Muse reservation");
            Ok(())
        }).await
    }
    pub async fn video_waiting(&self, id: String) -> anyhow::Result<bool> {
        self.with(move|c| {
            Ok(c.query_row("SELECT EXISTS(SELECT 1 FROM recovery prior JOIN recovery current
                ON current.account=prior.account WHERE current.id=? AND prior.reason='muse_media_quota_exhausted'
                AND prior.next_ms>?)",params![id,crate::infra::time::now_ms() as i64],|row|row.get(0))?)
        }).await
    }
    pub async fn begin(&self, id: String, baseline: Value) -> anyhow::Result<bool> {
        self.with(move|c|{
            let data=serde_json::to_string(&baseline)?;
            ensure!(data.len()<=64*1024 && baseline["prompt"].is_string(),"invalid Muse baseline");
            Ok(c.execute("UPDATE submission SET phase='submitting',baseline=? WHERE id=? AND phase='reserved' AND original IS NOT NULL AND EXISTS(SELECT 1 FROM jobs j WHERE j.id=submission.id AND j.status='in_progress' AND j.process=?)",params![data,id,*PROCESS])?==1)
        }).await
    }
    pub async fn checkpoint(&self, id: String, thread: String) -> anyhow::Result<bool> {
        self.with(move |c| {
            Ok(c.execute(
                "UPDATE jobs SET thread=? WHERE id=? AND status='in_progress' AND process=? AND thread IS NULL AND id IN (SELECT id FROM submission WHERE phase='submitting')",
                params![thread, id, *PROCESS],
            )? == 1)
        })
        .await
    }

    /// Only an existing thread may be read again. The persisted claim count
    /// also bounds recovery after crashes between claiming and opening a page.
    pub async fn release_resume(&self, id: String, reason: &'static str) -> anyhow::Result<bool> {
        self.with(move |c| {
            let tx=c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let now=crate::infra::time::now_ms() as i64;
            let changed=tx.execute("UPDATE jobs SET process='' WHERE id=? AND status='in_progress'
                AND process=? AND thread IS NOT NULL AND created>? AND id IN (SELECT id FROM recovery WHERE attempts<?)",
                params![id,*PROCESS,now-RECOVERY_BUDGET_MS,MAX_RECOVERIES])?;
            if changed==1 {
                tx.execute("UPDATE recovery SET reason=?,next_ms=?+(5000 << attempts) WHERE id=?",params![reason,now,id])?;
            }
            tx.commit()?;
            Ok(changed==1)
        }).await
    }
    /// The durable submission barrier is the last point at which a retry is safe.
    pub async fn discard_unsubmitted(&self, id: String) -> anyhow::Result<bool> {
        self.with(move |connection| {
            if connection.execute("UPDATE jobs SET status='failed',idem=char(0)||id WHERE id=? AND process=? AND status='in_progress' AND id IN (SELECT id FROM submission WHERE phase='reserved' AND original IS NOT NULL)",params![id,*PROCESS])?==1{return Ok(true);}
            Ok(connection.execute(
                "DELETE FROM jobs WHERE id=? AND process=? AND status='in_progress' AND thread IS NULL AND id IN (SELECT id FROM submission WHERE phase='reserved' AND original IS NULL)",
                params![id, *PROCESS],
            )?==1)
        }).await
    }

    pub async fn finish(
        &self,
        id: String,
        result: Option<(String, Vec<u8>)>,
        duration: Option<u64>,
        reason: Option<&'static str>,
    ) -> anyhow::Result<String> {
        self.with(move |connection| {
            let (status, mime, data) = match result {
                Some((mime, data)) => ("completed", Some(mime), Some(data)),
                None if matches!(reason,Some("muse_media_refused"|"muse_media_quota_exhausted")) => ("failed",None,None),
                None => ("interrupted", None, None),
            };
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let changed=tx.execute(
                "UPDATE jobs SET status=?,mime=?,data=? WHERE id=? AND status='in_progress' AND process=?",
                params![status, mime, data, id, *PROCESS],
            )?;
            if changed==1{
                let until=if reason==Some("muse_media_quota_exhausted") {
                    crate::infra::time::now_ms() as i64+VIDEO_WAIT_MS
                }else{0};
                tx.execute("UPDATE recovery SET reason=?,next_ms=? WHERE id=?",params![reason,until,id])?;
                tx.execute("UPDATE submission SET duration=?,phase='terminal' WHERE id=?",params![duration,id])?;
            }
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

    pub async fn confirm_stop(&self, id: String) -> anyhow::Result<()> {
        self.with(move|c|{c.execute("UPDATE submission SET stopped=1 WHERE id=? AND EXISTS(SELECT 1 FROM jobs j WHERE j.id=submission.id AND j.status='cancelled')",[id])?;Ok(())}).await
    }
    pub async fn pending(&self, task: Option<String>) -> anyhow::Result<Vec<UsageLog>> {
        self.with(move|c|{
            // The background reconciler must close abandoned attempts even
            // when no client returns to poll after the recovery deadline.
            c.execute("UPDATE jobs SET status='interrupted' WHERE process<>? AND thread IS NOT NULL
                AND status='in_progress' AND (created<=? OR id IN (SELECT id FROM recovery WHERE attempts>=?))",
                params![*PROCESS,crate::infra::time::now_ms() as i64-RECOVERY_BUDGET_MS,MAX_RECOVERIES])?;
            // A lost worker without a thread cannot safely submit again.
            c.execute("UPDATE jobs SET status='interrupted' WHERE process<>? AND thread IS NULL AND status='in_progress' AND id IN(SELECT id FROM submission WHERE phase='submitting')",[&*PROCESS])?;
            let mut query=c.prepare("SELECT j.id,j.status,s.original,s.duration,length(j.data),j.kind,s.phase,r.reason
                FROM submission s JOIN jobs j ON j.id=s.id LEFT JOIN recovery r ON r.id=s.id WHERE s.settled=0 AND s.original IS NOT NULL
                AND j.status IN ('completed','interrupted','cancelled','failed') AND (?1 IS NULL OR j.id=?1) LIMIT 512")?;
            let mut rows=query.query([task])?;
            let mut logs=Vec::new();
            while let Some(row)=rows.next()?{
                let mut log:UsageLog=serde_json::from_str(&row.get::<_,String>(2)?)?;
                let id:String=row.get(0)?;
                let status:String=row.get(1)?;
                let kind:String=row.get(5)?;
                ensure!(log.media_task_id.as_deref()==Some(&id) && log.provider_type.as_str()=="muse_web","invalid Muse receipt");
                let now=crate::infra::time::now_ms();
                log.completed_at_ms=now;
                log.duration_ms=now.saturating_sub(log.started_at_ms);
                log.end_to_end_duration_ms=log.duration_ms;
                log.upstream_duration_ms=log.duration_ms;
                log.media_status=Some(status.clone());
                log.stream_status=Some(status.clone());
                if status=="completed"{
                    let measurement=if kind=="video"{
                        row.get::<_,Option<u64>>(3)?.filter(|d|*d>0).map(|ms|{
                            log.video_duration_seconds=u32::try_from(ms.div_ceil(1000)).ok();
                            ("video.output_millisecond",ms)
                        })
                    }else{
                        log.image_count=Some(1);
                        log.image_bytes=row.get(4)?;
                        Some(("image.output",1))
                    };
                    if measurement.is_none() {
                        log.usage_state=crate::domain::usage::store::UsageState::Missing;
                        log.failure_kind=Some("muse_video_duration_unverified".into());
                    }
                    log.value_resources=measurement.map(|(dimension,quantity)|crate::domain::usage::value_pricing::ResourceUsage{
                        codex_receipt:None,response_id:None,quantities:[(dimension.into(),quantity)].into(),
                        source:"muse_web_result".into(),estimated:false,version:crate::domain::usage::value_pricing::RESOURCE_ESTIMATE_VERSION.into()
                    });
                }else{
                    use crate::domain::usage::store::UsageOutcome;
                    let reason=row.get::<_,Option<String>>(7)?;
                    let (code,outcome,failure)=match (status.as_str(),row.get::<_,String>(6)?.as_str(),reason.as_deref()){
                        (_, "reserved",_) => (if status=="cancelled"{409}else{502},UsageOutcome::Interrupted,"request_not_sent"),
                        ("failed",_,Some("muse_media_quota_exhausted")) => (429,UsageOutcome::RateLimited,"muse_media_quota_exhausted"),
                        ("failed",_,Some("muse_media_refused")) => (422,UsageOutcome::ClientError,"muse_media_refused"),
                        _ => (if status=="cancelled"{409}else{502},UsageOutcome::Interrupted,"upstream_outcome_unknown")
                    };
                    log.status_code=code;
                    log.outcome=outcome;
                    log.failure_kind=Some(failure.into());
                }
                logs.push(log);
            }
            Ok(logs)
        }).await
    }
    pub async fn settled(&self, id: String) -> anyhow::Result<()> {
        self.with(move|c|{
            c.execute("UPDATE submission SET settled=1 WHERE id=? AND EXISTS(SELECT 1 FROM jobs j WHERE j.id=submission.id AND j.status<>'in_progress')",[id])?;
            Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn muse_unsubmitted_restart_and_expiry_preserve_receipts_until_acknowledged() {
        let path = std::env::temp_dir().join(format!("muse-restart-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let jobs = Jobs(path.clone());
        let reserve = || {
            jobs.reserve(
                "owner".into(),
                "key".into(),
                "digest".into(),
                None,
                "video".into(),
                "account".into(),
            )
        };
        let (first, _) = reserve().await.unwrap();
        let mut log = UsageLog::new(
            crate::domain::providers::model::AppKind::Codex,
            "p".into(),
            "provider".into(),
            crate::domain::providers::model::ProviderType::MuseWeb,
            200,
            0,
            Default::default(),
            Default::default(),
        );
        log.media_task_id = Some(first.id.clone());
        jobs.bind(first.id.clone(), log.clone()).await.unwrap();
        let db = Connection::open(path.join("muse-media.sqlite")).unwrap();
        db.execute("UPDATE jobs SET process='prior'", []).unwrap();
        let (next, new) = reserve().await.unwrap();
        assert!(new && next.id != first.id);
        let receipts = jobs.pending(None).await.unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].failure_kind.as_deref(),
            Some("request_not_sent")
        );
        jobs.settled(first.id).await.unwrap();

        log.media_task_id = Some(next.id.clone());
        jobs.bind(next.id.clone(), log).await.unwrap();
        assert!(jobs
            .begin(next.id.clone(), serde_json::json!({"prompt":"digest"}))
            .await
            .unwrap());
        assert!(jobs
            .checkpoint(next.id.clone(), "thread".into())
            .await
            .unwrap());
        db.execute("UPDATE jobs SET created=0", []).unwrap();
        let receipts = jobs.pending(None).await.unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].failure_kind.as_deref(),
            Some("upstream_outcome_unknown")
        );
        jobs.settled(next.id.clone()).await.unwrap();
        assert!(jobs
            .get("owner".into(), next.id, false)
            .await
            .unwrap()
            .is_none());
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn muse_recovery_budget_survives_restart_and_excludes_unrelated_work() {
        let path = std::env::temp_dir().join(format!("muse-recovery-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let jobs = Jobs(path.clone());
        let reserve = |who: &str, key: &str, account: &str, kind: &str| {
            jobs.reserve(
                who.into(),
                key.into(),
                "digest".into(),
                None,
                kind.into(),
                account.into(),
            )
        };
        let (job, _) = reserve("owner", "a", "first", "video").await.unwrap();
        let db = Connection::open(path.join("muse-media.sqlite")).unwrap();
        db.execute(
            "UPDATE jobs SET thread='existing',process='prior' WHERE id=?",
            [&job.id],
        )
        .unwrap();
        db.execute(
            "UPDATE submission SET phase='submitting',baseline='{}' WHERE id=?",
            [&job.id],
        )
        .unwrap();
        // An older job has no recovery row. Each GET may claim at most once.
        db.execute("DELETE FROM recovery WHERE id=?", [&job.id])
            .unwrap();
        for i in 1..=MAX_RECOVERIES {
            let (task, claimed) = jobs
                .get("owner".into(), job.id.clone(), true)
                .await
                .unwrap()
                .unwrap();
            assert!(claimed);
            assert_eq!(task.recoveries, i);
            assert!(
                !jobs
                    .get("owner".into(), job.id.clone(), true)
                    .await
                    .unwrap()
                    .unwrap()
                    .1
            );
            let released = jobs
                .release_resume(job.id.clone(), "muse_media_busy")
                .await
                .unwrap();
            assert_eq!(released, i < MAX_RECOVERIES);
            if released {
                let (waiting, claimed) = jobs
                    .get("owner".into(), job.id.clone(), true)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!claimed && waiting.retry_after > 0);
                db.execute("UPDATE recovery SET next_ms=0 WHERE id=?", [&job.id])
                    .unwrap();
            }
        }
        db.execute("UPDATE jobs SET process='prior' WHERE id=?", [&job.id])
            .unwrap();
        let (task, claimed) = jobs
            .get("owner".into(), job.id, true)
            .await
            .unwrap()
            .unwrap();
        assert!(!claimed);
        assert_eq!(task.status, "interrupted");
        let (a, _) = reserve("owner", "b", "first", "video").await.unwrap();
        let (queued, _) = reserve("other", "a", "first", "video").await.unwrap();
        jobs.finish(a.id, None, None, Some("muse_media_quota_exhausted"))
            .await
            .unwrap();
        assert!(jobs.video_waiting(queued.id).await.unwrap());
        assert!(!reserve("owner", "b", "first", "video").await.unwrap().1);
        assert!(reserve("other", "c", "first", "video").await.is_err());
        assert!(reserve("other", "c", "first", "image").await.unwrap().1);
        assert!(reserve("other", "d", "second", "video").await.unwrap().1);
        db.execute("UPDATE recovery SET next_ms=0", []).unwrap();
        assert!(reserve("other", "e", "first", "video").await.unwrap().1);
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn muse_reopened_thread_can_finish_once_after_transient_diagnosis() {
        let path = std::env::temp_dir().join(format!("muse-late-media-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let jobs = Jobs(path.clone());
        let reserve = || {
            jobs.reserve(
                "owner".into(),
                "key".into(),
                "digest".into(),
                None,
                "video".into(),
                "account".into(),
            )
        };
        let (job, _) = reserve().await.unwrap();
        let id = job.id;
        let mut log = UsageLog::new(
            crate::domain::providers::model::AppKind::Codex,
            "p".into(),
            "provider".into(),
            crate::domain::providers::model::ProviderType::MuseWeb,
            200,
            0,
            Default::default(),
            Default::default(),
        );
        log.media_task_id = Some(id.clone());
        jobs.bind(id.clone(), log).await.unwrap();
        let baseline = serde_json::json!({"prompt":"digest"});
        assert!(jobs.begin(id.clone(), baseline.clone()).await.unwrap());
        assert!(jobs.checkpoint(id.clone(), "thread".into()).await.unwrap());
        assert!(jobs
            .release_resume(id.clone(), "muse_media_busy")
            .await
            .unwrap());
        assert!(!reserve().await.unwrap().1);
        Connection::open(path.join("muse-media.sqlite"))
            .unwrap()
            .execute("UPDATE recovery SET next_ms=0 WHERE id=?", [&id])
            .unwrap();
        let restarted = Jobs(path.clone());
        let (task, claimed) = restarted
            .get("owner".into(), id.clone(), true)
            .await
            .unwrap()
            .unwrap();
        assert!(claimed);
        assert_eq!(task.thread.as_deref(), Some("thread"));
        assert!(!restarted.begin(id.clone(), baseline).await.unwrap());
        assert_eq!(
            restarted
                .finish(
                    id.clone(),
                    Some(("video/mp4".into(), vec![1, 2, 3])),
                    Some(5000),
                    None
                )
                .await
                .unwrap(),
            "completed"
        );
        assert!(!restarted
            .release_resume(id, "muse_media_busy")
            .await
            .unwrap());
        assert_eq!(restarted.pending(None).await.unwrap().len(), 1);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn muse_terminal_video_diagnoses_and_cancellation_survive_late_attachments() {
        let path = std::env::temp_dir().join(format!("muse-closed-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let jobs = Jobs(path.clone());
        for reason in [
            "cancelled",
            "muse_media_refused",
            "muse_media_quota_exhausted",
        ] {
            let (job, new) = jobs
                .reserve(
                    "owner".into(),
                    reason.into(),
                    "digest".into(),
                    None,
                    "video".into(),
                    "account".into(),
                )
                .await
                .unwrap();
            assert!(new);
            let id = job.id;
            let mut log = UsageLog::new(
                crate::domain::providers::model::AppKind::Codex,
                "p".into(),
                "provider".into(),
                crate::domain::providers::model::ProviderType::MuseWeb,
                200,
                0,
                Default::default(),
                Default::default(),
            );
            log.media_task_id = Some(id.clone());
            jobs.bind(id.clone(), log).await.unwrap();
            let baseline = serde_json::json!({"prompt":"digest"});
            assert!(jobs.begin(id.clone(), baseline.clone()).await.unwrap());
            assert!(jobs.checkpoint(id.clone(), "thread".into()).await.unwrap());
            let expected = if reason == "cancelled" {
                assert!(jobs.cancel("owner".into(), id.clone()).await.unwrap());
                "cancelled"
            } else {
                assert_eq!(
                    jobs.finish(id.clone(), None, None, Some(reason))
                        .await
                        .unwrap(),
                    "failed"
                );
                "failed"
            };
            let reopened = Jobs(path.clone());
            assert!(!reopened.begin(id.clone(), baseline).await.unwrap());
            assert_eq!(
                reopened
                    .finish(
                        id.clone(),
                        Some(("video/mp4".into(), vec![1])),
                        Some(100),
                        None
                    )
                    .await
                    .unwrap(),
                expected
            );
            assert_eq!(
                reopened.video_waiting(id.clone()).await.unwrap(),
                reason == "muse_media_quota_exhausted"
            );
            assert!(
                !reopened
                    .get("owner".into(), id, true)
                    .await
                    .unwrap()
                    .unwrap()
                    .1
            );
        }
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn muse_submission_barrier_is_one_way_and_owner_scoped() {
        let path = std::env::temp_dir().join(format!("muse-outbox-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        let jobs = Jobs(path.clone());
        let reserve = || {
            jobs.reserve(
                "owner".into(),
                "key".into(),
                "digest".into(),
                None,
                "image".into(),
                "account".into(),
            )
        };
        let (first, _) = reserve().await.unwrap();
        assert!(jobs.discard_unsubmitted(first.id.clone()).await.unwrap());
        let (second, new) = reserve().await.unwrap();
        assert!(new && first.id != second.id);
        assert!(jobs
            .get("other".into(), second.id.clone(), true)
            .await
            .unwrap()
            .is_none());
        let mut log = UsageLog::new(
            crate::domain::providers::model::AppKind::Codex,
            "p".into(),
            "provider".into(),
            crate::domain::providers::model::ProviderType::MuseWeb,
            200,
            0,
            Default::default(),
            Default::default(),
        );
        log.media_task_id = Some(second.id.clone());
        jobs.bind(second.id.clone(), log).await.unwrap();
        assert!(jobs
            .begin(second.id.clone(), serde_json::json!({"prompt":"digest"}))
            .await
            .unwrap());
        assert!(!jobs
            .begin(second.id.clone(), serde_json::json!({"prompt":"digest"}))
            .await
            .unwrap());
        assert!(!jobs.discard_unsubmitted(second.id.clone()).await.unwrap());
        assert!(!reserve().await.unwrap().1);
        Connection::open(path.join("muse-media.sqlite"))
            .unwrap()
            .execute("UPDATE jobs SET process='prior'", [])
            .unwrap();
        let (job, claimed) = jobs
            .get("owner".into(), second.id.clone(), true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, "interrupted");
        assert!(!claimed);
        let pending = jobs.pending(None).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            pending[0].failure_kind.as_deref(),
            Some("upstream_outcome_unknown")
        );
        std::fs::remove_dir_all(path).unwrap();
    }
}
