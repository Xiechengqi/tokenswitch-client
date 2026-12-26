use super::*;
use crate::{
    clients::muse_web::{self, Receipt},
    domain::muse::BrowserFailure as Failure,
    domain::providers::runtime::ProviderRuntimePlan,
    domain::usage::store::UsageLogContext,
    repository::muse_jobs::Jobs,
};

static BROWSERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
// Serialize handoff with acknowledgement so a cancellation cannot settle
// immediately before the pending ledger row is inserted.
static MEDIA_RECEIPTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Submission<'a> = (
    &'a UsageLogContext,
    &'a ProviderRuntimePlan,
    &'a str,
    Option<ValueAttemptGuard>,
    Option<crate::domain::usage::value_pricing::ResourcePlan>,
);
type BrowserQueues = std::collections::HashMap<String, std::sync::Weak<tokio::sync::Semaphore>>;

fn same_muse_credentials(a: &Account, b: &Account) -> bool {
    a.provider_type == ProviderType::MuseOAuth
        && a.auth_identity_generation == b.auth_identity_generation
        && a.token_refresh_generation == b.token_refresh_generation
        && a.access_token == b.access_token
        && a.raw.as_ref().and_then(|r| r.get("museScopePrivateKey"))
            == b.raw.as_ref().and_then(|r| r.get("museScopePrivateKey"))
}
impl ServerStateInner {
    /// No redirects, cookies or transparent retries. Cache keys are digests so the
    /// registry retains neither raw proxy credentials nor Muse grants.
    pub(crate) fn muse_client(
        &self,
        account: &Account,
        purpose: &'static str,
    ) -> anyhow::Result<reqwest::Client> {
        use sha2::{Digest, Sha256};
        type Pool = std::collections::HashMap<[u8; 32], (std::time::Instant, reqwest::Client)>;
        static CLIENTS: std::sync::LazyLock<std::sync::Mutex<Pool>> =
            std::sync::LazyLock::new(Default::default);
        let key: [u8; 32] = Sha256::digest(serde_json::to_vec(&(
            &self.config_dir,
            &account.id,
            account.auth_identity_generation,
            account.token_refresh_generation,
            account
                .raw
                .as_ref()
                .and_then(|raw| raw.get("museScopePrivateKey")),
            purpose,
            crate::infra::http::outbound_proxy_url()?,
            std::env::var("TOKENSWITCH_PROVISION_IP_FAMILY").ok(),
        ))?)
        .into();
        let mut pool = CLIENTS.lock().expect("Muse client pool");
        let now = std::time::Instant::now();
        let idle = Duration::from_secs(60);
        pool.retain(|_, (last, _)| now.duration_since(*last) < idle);
        if let Some((last, client)) = pool.get_mut(&key) {
            *last = now;
            return Ok(client.clone());
        }
        let client = crate::infra::http::outbound_client_builder()?
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .cookie_store(false)
            .connect_timeout(Duration::from_secs(30))
            .pool_idle_timeout(idle)
            .pool_max_idle_per_host(2)
            .tcp_keepalive(idle)
            .no_gzip()
            .build()?;
        if pool.len() >= 32 {
            if let Some(old) = pool.iter().min_by_key(|(_, v)| v.0).map(|(id, _)| *id) {
                pool.remove(&old);
            }
        }
        pool.insert(key, (now, client.clone()));
        Ok(client)
    }
    /// Reconcile the two databases using the original, immutable generation identity.
    /// The media database never invents a new billable request for a poll or restart.
    pub(crate) async fn reconcile_muse_jobs(
        self: &Arc<Self>,
        task: Option<String>,
    ) -> anyhow::Result<()> {
        if !self.config_dir.join("muse-media.sqlite").exists() {
            return Ok(());
        }
        let _serial = MEDIA_RECEIPTS.lock().await;
        let jobs = Jobs(self.config_dir.clone());
        let mut first_error = None;
        for log in jobs.pending(task).await? {
            // A conflict for one owner must not prevent another owner's recovery.
            if let Err(error) = self.settle_muse_receipt(&jobs, log).await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn settle_muse_receipt(
        self: &Arc<Self>,
        jobs: &Jobs,
        mut log: crate::domain::usage::store::UsageLog,
    ) -> anyhow::Result<()> {
        let id = log
            .media_task_id
            .clone()
            .context("missing Muse receipt identity")?;
        let request = log.request_id.clone();
        let previous = self
            .query_usage(move |store| store.find_request(&request))
            .await?;
        let mut duplicate = false;
        if let Some(prev) = previous {
            let placeholder =
                prev.provider_id == "unresolved-route" && prev.media_task_id.is_none();
            let admission = prev.failure_kind.as_deref() == Some("quota_admission");
            let same = prev.media_task_id.as_ref() == Some(&id)
                && prev.operation == log.operation
                && prev.provider_id == log.provider_id
                && prev.attempt_count == log.attempt_count;
            anyhow::ensure!(
                (same || placeholder || admission)
                    && prev.user_email == log.user_email
                    && prev.share_id == log.share_id,
                "conflicting Muse receipt"
            );
            duplicate = same
                && prev.media_status == log.media_status
                && prev.value_resources == log.value_resources;
            if !duplicate {
                anyhow::ensure!(
                    placeholder || admission || prev.media_status.as_deref() != Some("completed"),
                    "completed Muse receipt is immutable"
                );
                log.usage_revision = prev
                    .usage_revision
                    .checked_add(1)
                    .context("Muse usage revision overflow")?;
                log.quota_attribution = prev.quota_attribution;
                log.reset_router_sync_state();
            }
        }
        if !duplicate {
            log.include_in_share_counters();
            self.push_usage_log(log.clone()).await?;
            self.emit_event(
                ServerEvent::new("usage.created", "usage")
                    .id(log.request_id.clone())
                    .app(log.app),
            );
            notify_router_share_log_sync(self);
        }
        jobs.settled(id).await
    }

    /// Check the current operation grant for an existing job without reserving quota or a generation slot.
    pub(crate) async fn check_muse_media_access(
        &self,
        share_id: &str,
        context: &UsageLogContext,
        model: &str,
        runtime: &ProviderRuntimePlan,
    ) -> anyhow::Result<()> {
        self.check_muse_access(share_id, context, model, runtime, None)
            .await
    }

    async fn check_muse_access(
        &self,
        share_id: &str,
        context: &UsageLogContext,
        model: &str,
        runtime: &ProviderRuntimePlan,
        request: Option<crate::domain::usage::value_pricing::ResourcePlan>,
    ) -> anyhow::Result<()> {
        let mut plan = request.unwrap_or_else(|| {
            crate::domain::usage::value_pricing::resource_request_plan(
                &serde_json::json!({"model":model,"n":1}),
                context.operation,
            )
        });
        plan.binding_fingerprint =
            Some(crate::domain::sharing::capability_intent::binding_fingerprint(runtime));
        let config = self.config.read().await;
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        shares
            .check_for_invocation(
                share_id,
                runtime.provider_key.app,
                context.user_email.as_deref(),
                crate::infra::time::now_ms() as i64,
            )
            .map_err(|_| anyhow::anyhow!("VALUE_QUOTA_SHARE_REVOKED"))?;
        let share = shares.get(share_id).context("VALUE_QUOTA_SHARE_REVOKED")?;
        let key = &runtime.provider_key;
        anyhow::ensure!(
            context.quota_app.is_none_or(|app| app == key.app)
                && share.bindings.iter().any(|b| b.app == key.app
                    && b.provider_id == key.provider_id
                    && b.provider_type == ProviderType::MuseWeb)
                && providers
                    .runtime_plan(key.app, &key.provider_id)
                    .is_some_and(|p| p.provider_revision == runtime.provider_revision
                        && p.runtime_fingerprint == runtime.runtime_fingerprint),
            "VALUE_QUOTA_SHARE_REVOKED"
        );
        self.check_share_capabilities(
            share,
            context,
            model,
            Some(&plan),
            super::share_capability::ShareCapabilityRuntime {
                providers: &providers,
                accounts: &accounts,
            },
            &config,
        )
    }

    pub(crate) async fn record_muse_key_rejection(&self, expected: &Account) {
        let _ = self
            .try_mutate_accounts_immediate(|accounts| {
                let live = accounts
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == expected.id && same_muse_credentials(a, expected))
                    .ok_or(())?;
                if crate::domain::muse::key_rejected(live) {
                    return Err(());
                }
                let mut profile = live
                    .profile
                    .take()
                    .filter(serde_json::Value::is_object)
                    .unwrap_or_else(|| serde_json::json!({}));
                profile["rejectedKeyGeneration"] = serde_json::json!(live.token_refresh_generation);
                live.profile = Some(profile);
                Ok(())
            })
            .await;
    }

    /// Generation and scope checks fence late receipts, including delete/recreate of the same ID.
    pub(crate) async fn observe_muse_subscription(
        &self,
        expected: &Account,
        subscription: &serde_json::Value,
        reset: Option<i64>,
    ) {
        self.record_muse_subscription(expected, subscription, reset, false)
            .await;
    }

    pub(crate) async fn observe_late_muse_subscription(
        &self,
        expected: &Account,
        subscription: &Value,
    ) {
        self.record_muse_subscription(expected, subscription, None, true)
            .await;
    }

    async fn record_muse_subscription(
        &self,
        expected: &Account,
        subscription: &Value,
        reset: Option<i64>,
        late: bool,
    ) {
        let now = crate::infra::time::now_ms() as i64;
        let _ = self
            .try_mutate_accounts_immediate(|store| {
                let current = store
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == expected.id && same_muse_credentials(a, expected))
                    .ok_or(())?;
                if late && current.quota_refreshed_at != expected.quota_refreshed_at {
                    return Err(()); // another response already refreshed this account
                }
                if let Some(until) =
                    reset.filter(|t| *t > current.rate_limited_until.unwrap_or(now))
                {
                    current.rate_limited_until = Some(until);
                } else if let Some(quota) = crate::domain::muse::subscription_snapshot(
                    current.quota.as_ref(),
                    subscription,
                    now,
                ) {
                    current.quota_percent = quota
                        .tiers
                        .iter()
                        .find(|t| t.name == "weekly")
                        .and_then(|t| t.utilization);
                    current.quota = Some(quota);
                    current.quota_refreshed_at = Some(now);
                } else {
                    return Err(());
                }
                Ok(())
            })
            .await;
    }
    pub(crate) async fn observe_muse_model(&self, expected: &Account, model: &str, allowed: bool) {
        use crate::domain::accounts::capability_evidence::{
            self as e, AccountCapabilityObservationDraft, AccountCapabilityObservationState,
        };
        if crate::domain::muse::code_model(model).is_none() {
            return;
        }
        let now = crate::infra::time::now_ms() as i64;
        let state = if allowed {
            AccountCapabilityObservationState::Supported
        } else {
            AccountCapabilityObservationState::Unsupported
        };
        if e::fresh_observation_state(expected, "muse_model", model, now + 5 * 60 * 1000)
            == Some(state)
        {
            return;
        }
        let draft = AccountCapabilityObservationDraft::new(
            "muse_model",
            model,
            state,
            "meta_responses",
            None,
            now,
            now + 30 * 60 * 1000,
        );
        let _ = self
            .try_mutate_accounts_immediate(|store| {
                let current = store
                    .find_for_provider(ProviderType::MuseOAuth, Some(&expected.id))
                    .ok_or(())?;
                if !same_muse_credentials(current, expected) {
                    return Err(());
                }
                Ok(store.record_account_capability_observations(&expected.id, [draft]))
            })
            .await;
    }
    async fn authorize_muse_submission(
        &self,
        active: &Account,
        inc: u64,
        id: Option<&str>,
        grant: Submission<'_>,
        baseline: serde_json::Value,
    ) -> Result<(), Failure> {
        let (ctx, plan, model, attempt, request) = grant;
        if let Some(share) = ctx.share_id.as_deref() {
            self.check_muse_access(share, ctx, model, plan, request)
                .await
                .map_err(|_| Failure::new(403, "Muse permission changed before submission"))?;
        } else {
            // A local administrator probe has no Share, but a changed provider
            // or credential must invalidate the pending browser operation too.
            let key = &plan.provider_key;
            if id.is_some()
                || !self
                    .providers
                    .read()
                    .await
                    .runtime_plan(key.app, &key.provider_id)
                    .is_some_and(|p| {
                        p.provider_revision == plan.provider_revision
                            && p.runtime_fingerprint == plan.runtime_fingerprint
                    })
            {
                return Err(Failure::new(409, "Muse binding changed before submission"));
            }
        }
        let current = self
            .find_account_for_provider_with_incarnation(ProviderType::MuseWeb, &active.id)
            .await;
        if !current.is_some_and(|(a, n)| {
            n == inc
                && a.auth_identity_generation == active.auth_identity_generation
                && a.token_refresh_generation == active.token_refresh_generation
        }) {
            return Err(Failure::new(
                409,
                "Muse credentials changed before submission",
            ));
        }

        let Some(id) = id else { return Ok(()) };
        let jobs = Jobs(self.config_dir.clone());
        let _serial = MEDIA_RECEIPTS.lock().await;
        if !jobs
            .active(id.into())
            .await
            .map_err(|_| Failure::new(503, "Muse task state unavailable"))?
        {
            return Err(Failure::new(409, "Muse task cancelled"));
        }
        if model == "muse-video"
            && jobs
                .video_waiting(id.into())
                .await
                .map_err(|_| Failure::new(503, "Muse task state unavailable"))?
        {
            return Err(Failure::new(429, "muse_media_quota_exhausted"));
        }
        // A billing failure cannot have clicked Send. Leave the reservation
        // releasable until the ledger has accepted the original attempt.
        if let Some(guard) = attempt {
            guard
                .handoff_task(id.into(), crate::infra::time::now_ms() as i64 + 86400000)
                .await
                .map_err(|_| Failure::new(503, "Muse billing handoff failed"))?;
        }
        if !jobs
            .begin(id.into(), baseline)
            .await
            .map_err(|_| Failure::new(503, "Muse submission checkpoint unavailable"))?
        {
            return Err(Failure::new(409, "Muse task cancelled"));
        }
        if !jobs
            .active(id.into())
            .await
            .map_err(|_| Failure::new(503, "Muse task state unavailable"))?
        {
            return Err(Failure::new(409, "Muse task cancelled"));
        }
        Ok(())
    }

    pub(crate) async fn run_muse_browser(
        self: &Arc<Self>,
        expected: &Account,
        command: serde_json::Value,
        job: Option<&str>,
        submission: Option<Submission<'_>>,
    ) -> Result<serde_json::Value, Failure> {
        self.run_muse_browser_stream(expected, command, job, submission, None)
            .await
    }
    pub(crate) async fn run_muse_browser_stream(
        self: &Arc<Self>,
        expected: &Account,
        mut command: serde_json::Value,
        job: Option<&str>,
        mut submission: Option<Submission<'_>>,
        deltas: Option<tokio::sync::mpsc::Sender<String>>,
    ) -> Result<serde_json::Value, Failure> {
        if self.credential_persistence_degraded() {
            return Err(Failure::new(
                503,
                "Muse credentials are waiting for durable persistence",
            ));
        }
        // Queue before taking a browser slot. A single busy account cannot occupy the pool.
        static WAITERS: std::sync::LazyLock<std::sync::Mutex<BrowserQueues>> =
            std::sync::LazyLock::new(Default::default);
        let queue = {
            let mut queues = WAITERS.lock().expect("Muse queue registry");
            queues.retain(|_, v| v.strong_count() > 0);
            queues
                .get(&expected.id)
                .and_then(|v| v.upgrade())
                .unwrap_or_else(|| {
                    let q = Arc::new(tokio::sync::Semaphore::new(4));
                    queues.insert(expected.id.clone(), Arc::downgrade(&q));
                    q
                })
        };
        let _queued = queue
            .try_acquire_owned()
            .map_err(|_| Failure::new(429, "Muse account queue is full"))?;
        let (_account, _slot) = tokio::time::timeout(Duration::from_secs(20), async {
            let account = self
                .account_refresh_locks
                .lock(ProviderType::MuseWeb, &expected.id)
                .await;
            let slot = BROWSERS
                .acquire()
                .await
                .expect("permanent Muse browser pool");
            (account, slot)
        })
        .await
        .map_err(|_| Failure::new(429, "Muse account queue timed out"))?;
        let (mut active, inc) = self
            .find_account_for_provider_with_incarnation(ProviderType::MuseWeb, &expected.id)
            .await
            .ok_or_else(|| Failure::new(409, "Muse account was removed"))?;
        if active.auth_identity_generation != expected.auth_identity_generation
            || active
                .raw
                .as_ref()
                .and_then(|r| r.get("museScopePrivateKey"))
                != expected
                    .raw
                    .as_ref()
                    .and_then(|r| r.get("museScopePrivateKey"))
        {
            return Err(Failure::new(409, "Muse account was replaced"));
        }
        let cookie = active
            .access_token
            .as_deref()
            .filter(|s| crate::domain::muse::valid_session_cookie(s))
            .ok_or_else(|| Failure::new(401, "Muse session requires import"))?;
        command["cookie"] = serde_json::Value::String(cookie.into());
        command["expiresAt"] = serde_json::json!(active.expires_at);
        #[cfg(test)]
        if active
            .raw
            .as_ref()
            .is_some_and(|r| r["testMuseBrowser"] == true)
        {
            command["_fixture"] = true.into();
        }
        let jobs = Jobs(self.config_dir.clone());
        if let Some(id) = job {
            if !jobs
                .active(id.into())
                .await
                .map_err(|_| Failure::new(503, "Muse task state unavailable"))?
            {
                return Err(Failure::new(409, "Muse task was cancelled"));
            }
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Receipt>(1);
        let (cancel, requested) = tokio::sync::watch::channel(false);
        let mut control = tokio::time::interval(Duration::from_secs(1));
        let submitting = command["thread"].is_null()
            && matches!(
                command["action"].as_str(),
                Some("text" | "image" | "edit" | "video")
            );
        if submitting && submission.is_none() {
            return Err(Failure::new(
                409,
                "Muse submission requires a current grant",
            ));
        }
        command["confirmSubmit"] = serde_json::json!(submitting);
        let mut sequence = 0u64;
        let mut emitted = String::new();
        let (mut authenticated, mut workspace, mut ready) = (false, false, false);
        let browser = muse_web::run(command, tx, requested);
        tokio::pin!(browser);
        let mut result = None;
        loop {
            tokio::select! {
                _=control.tick(), if job.is_some() && !*cancel.borrow()=>{
                    if !jobs.active(job.unwrap().into()).await.map_err(|_|Failure::new(503,"Muse task state unavailable"))?{
                        let _=cancel.send(true);
                    }
                }
                receipt=rx.recv()=> {
                    let Some(receipt)=receipt else {break};
                    authenticated|=receipt.authenticated==Some(true);
                    workspace|=receipt.workspace==Some(true);
                    ready|=receipt.ready==Some(true);
                    if let Some(delta)=receipt.delta{
                        if receipt.sequence!=Some(sequence+1) || emitted.len()+delta.len()>1024*1024{return Err(Failure::new(502,"Invalid Muse delta sequence"))}
                        if let Some(tx)=&deltas{
                            emitted.push_str(&delta);
                            sequence+=1;
                            tx.send(delta).await.map_err(|_|Failure::new(409,"Muse stream cancelled"))?;
                        }
                    }
                    if receipt.submitting {
                            let grant=submission.take().ok_or_else(||Failure::new(409,"Muse recovery cannot submit"))?;
                            let baseline=receipt.baseline.ok_or_else(||Failure::new(502,"Missing Muse submission evidence"))?;
                            self.authorize_muse_submission(&active,inc,job,grant,baseline).await?;
                            receipt.confirm.ok_or_else(||Failure::new(409,"Muse recovery cannot submit"))?.send(()).map_err(|_|Failure::new(502,"Muse worker stopped"))?;
                    }
                    if let Some(thread)=receipt.thread {
                        if let Some(id)=job {
                            if !jobs.checkpoint(id.to_string(),thread).await.map_err(|_|Failure::new(503,"Muse checkpoint unavailable"))? {
                                let _=cancel.send(true);
                            }
                        }
                    }
                    if let Some(session)=receipt.session {
                        if let Some(cookie)=session.cookie.filter(|c|crate::domain::muse::valid_session_cookie(c)) {
                            let expires=session.expires_at.filter(|n|*n>0);
                            if active.access_token.as_deref()!=Some(cookie.as_str()) || active.expires_at!=expires {
                                active=self.commit_muse_observation(&active,inc,AccountRefreshUpdate{access_token:Some(cookie),expires_at:expires,..Default::default()}).await?;
                            }
                        }
                    }
                }
                reply=&mut browser, if result.is_none()=> {result=Some(reply);}
            }
        }
        let value = match result {
            Some(reply) => reply,
            None => browser.await,
        };
        let current = self
            .find_account_for_provider_with_incarnation(ProviderType::MuseWeb, &expected.id)
            .await;
        if !current.is_some_and(|(a, n)| {
            n == inc
                && a.auth_identity_generation == active.auth_identity_generation
                && a.token_refresh_generation == active.token_refresh_generation
        }) {
            return Err(Failure::new(
                409,
                "Muse session changed during the operation",
            ));
        }
        let code = value.as_ref().err().map(|e| e.status);
        let mut health = serde_json::json!({
            "authentication":match code{Some(401)=>"expired",Some(403) if !authenticated=>"denied",_ if authenticated || value.is_ok()=>"valid",_=>"unknown"},
            "workspace":if workspace || value.is_ok(){"ready"}else if authenticated{"starting"}else if code==Some(409){"unavailable"}else{"unknown"},
            "page":if ready || value.is_ok(){"ready"}else if workspace{"unavailable"}else{"unknown"},
        });
        let old = active.profile.as_ref().and_then(|p| p.get("museHealth"));
        if !old.is_some_and(|prev| {
            ["authentication", "workspace", "page"]
                .iter()
                .all(|key| prev[key] == health[key])
        }) {
            health["observedAtMs"] = serde_json::json!(crate::infra::time::now_ms());
            let mut profile = active
                .profile
                .clone()
                .filter(|p| p.is_object())
                .unwrap_or_else(|| serde_json::json!({}));
            profile["museHealth"] = health;
            active = self
                .commit_muse_observation(
                    &active,
                    inc,
                    AccountRefreshUpdate {
                        profile: Some(profile),
                        last_refresh_error: active.last_refresh_error.clone(),
                        ..Default::default()
                    },
                )
                .await?;
        }
        if let Err(error) = &value {
            if error.status == 401 {
                self.try_mutate_accounts_immediate(|accounts| {
                    let current =
                        accounts.find_for_provider(ProviderType::MuseWeb, Some(&expected.id));
                    if accounts.account_incarnation(&expected.id) == Some(inc)
                        && current.is_some_and(|a| {
                            a.auth_identity_generation == active.auth_identity_generation
                                && a.token_refresh_generation == active.token_refresh_generation
                        })
                    {
                        accounts.mark_native_refresh_failure_with_relogin_hint(
                            &expected.id,
                            "Muse Web session expired".into(),
                            crate::domain::accounts::oauth::OAuthErrorKind::InvalidGrant,
                            true,
                        );
                    }
                    Ok::<_, ()>(())
                })
                .await
                .map_err(|_| Failure::new(503, "Could not persist Muse session status"))?
                .ok();
            }
        }
        let value = value?;
        if let Some(tx) = deltas {
            let remaining = value["text"]
                .as_str()
                .and_then(|s| s.strip_prefix(&emitted))
                .ok_or_else(|| Failure::new(502, "Inconsistent Muse stream result"))?;
            if !remaining.is_empty() {
                tx.send(remaining.into())
                    .await
                    .map_err(|_| Failure::new(409, "Muse stream cancelled"))?;
            }
        }
        let plan = value["plan"].as_str().map(str::to_owned);
        let weekly = value["weeklyUsedPercent"]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n));
        if weekly.is_some()
            || plan.is_some()
            || value["balance"].is_string()
            || value["extraUsedPercent"].is_number()
        {
            use crate::domain::accounts::store::AccountQuotaTier;
            let now = crate::infra::time::now_ms() as i64;
            let mut snapshot = active.quota.clone().unwrap_or_default();
            let mut extra = snapshot
                .extra_usage
                .take()
                .filter(|v| v.is_object())
                .unwrap_or_else(|| serde_json::json!({"source":"muse_web_settings"}));
            if let Some(used) = weekly {
                snapshot.success = true;
                snapshot.tiers = vec![AccountQuotaTier {
                    name: "weekly".into(),
                    utilization: Some(used),
                    ..Default::default()
                }];
                extra["observedAtMs"] = serde_json::json!(now);
                extra["resetText"] = value["resetText"].clone();
            }
            if value["balance"].is_string() || value["extraUsedPercent"].is_number() {
                extra["extraObservedAtMs"] = serde_json::json!(now);
                extra["balance"] = value["balance"].clone();
                extra["extraUsedPercent"] = value["extraUsedPercent"].clone();
            }
            snapshot.extra_usage = Some(extra);
            let update = AccountRefreshUpdate {
                subscription_level: plan,
                profile: Some(
                    serde_json::json!({"source":"muse_web_settings","observedAtMs":now,
                    "museHealth":active.profile.as_ref().and_then(|p|p.get("museHealth"))}),
                ),
                quota_percent: weekly.or(active.quota_percent),
                quota_refreshed_at: weekly.map(|_| now).or(active.quota_refreshed_at),
                quota: Some(snapshot),
                ..Default::default()
            };
            self.commit_muse_observation(&active, inc, update).await?;
        }
        Ok(value)
    }

    async fn commit_muse_observation(
        &self,
        expected: &Account,
        inc: u64,
        update: AccountRefreshUpdate,
    ) -> Result<Account, Failure> {
        self.try_mutate_accounts_immediate(|accounts| {
            let current = accounts.find_for_provider(ProviderType::MuseWeb, Some(&expected.id));
            if accounts.account_incarnation(&expected.id) != Some(inc)
                || !current.is_some_and(|a| {
                    a.auth_identity_generation == expected.auth_identity_generation
                        && a.token_refresh_generation == expected.token_refresh_generation
                })
            {
                return Err(Failure::new(
                    409,
                    "Muse session changed during the operation",
                ));
            }
            accounts
                .mark_refresh_success(&expected.id, update)
                .ok_or_else(|| Failure::new(409, "Muse account disappeared"))
        })
        .await
        .map_err(|_| Failure::new(503, "Could not persist the Muse session"))?
    }
}
