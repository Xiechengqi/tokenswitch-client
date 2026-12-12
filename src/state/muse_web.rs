use super::*;
use crate::{
    clients::muse_web::{self, Receipt},
    domain::muse::BrowserFailure as Failure,
    domain::providers::runtime::ProviderRuntimePlan,
    domain::usage::store::UsageLogContext,
    repository::muse_jobs::Jobs,
};

static BROWSERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

impl ServerStateInner {
    /// Check the current operation grant for an existing job without reserving quota or a generation slot.
    pub(crate) async fn check_muse_media_access(
        &self,
        share_id: &str,
        context: &UsageLogContext,
        model: &str,
        runtime: &ProviderRuntimePlan,
    ) -> anyhow::Result<()> {
        let mut plan = crate::domain::usage::value_pricing::resource_request_plan(
            &serde_json::json!({"model":model,"n":1}),
            context.operation,
        );
        plan.binding_fingerprint =
            Some(crate::domain::sharing::capability_intent::binding_fingerprint(runtime));
        let config = self.config.read().await;
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        let share = shares.get(share_id).context("VALUE_QUOTA_SHARE_REVOKED")?;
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

    pub(crate) async fn observe_muse_model(&self, expected: &Account, model: &str, allowed: bool) {
        use crate::domain::accounts::capability_evidence::{
            self as e, AccountCapabilityObservationDraft, AccountCapabilityObservationState,
        };
        if !crate::domain::muse::CODE_MODELS.contains(&model) {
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
                if current.auth_identity_generation != expected.auth_identity_generation
                    || current.token_refresh_generation != expected.token_refresh_generation
                {
                    return Err(());
                }
                Ok(store.record_account_capability_observations(&expected.id, [draft]))
            })
            .await;
    }
    pub(crate) async fn run_muse_browser(
        self: &Arc<Self>,
        expected: &Account,
        mut command: serde_json::Value,
        job: Option<&str>,
        attempt: Option<&ValueAttemptGuard>,
    ) -> Result<serde_json::Value, Failure> {
        if self.credential_persistence_degraded() {
            return Err(Failure::new(
                503,
                "Muse credentials are waiting for durable persistence",
            ));
        }
        let _slot = BROWSERS
            .try_acquire()
            .map_err(|_| Failure::new(429, "Muse browser capacity reached"))?;
        let _account = self
            .account_refresh_locks
            .try_lock(ProviderType::MuseWeb, &expected.id)
            .ok_or_else(|| Failure::new(429, "Muse account is busy"))?;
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
                    if receipt.submitting { if let Some(guard)=attempt {guard.mark_sent();} }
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
        let plan = value["plan"].as_str().map(str::to_owned);
        let weekly = value["weeklyUsedPercent"]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n));
        if weekly.is_some() || plan.is_some() {
            use crate::domain::accounts::store::{AccountQuota, AccountQuotaTier};
            let now = crate::infra::time::now_ms() as i64;
            let update = AccountRefreshUpdate {
                subscription_level: plan,
                profile: Some(serde_json::json!({"source":"muse_web_settings","observedAtMs":now})),
                quota_percent: weekly,
                quota_refreshed_at: weekly.map(|_| now),
                quota: weekly.map(|used| AccountQuota {
                    success: true,
                    tiers: vec![AccountQuotaTier {
                        name: "weekly".into(),
                        utilization: Some(used),
                        ..Default::default()
                    }],
                    extra_usage: Some(
                        serde_json::json!({"source":"muse_web_settings","observedAtMs":now}),
                    ),
                    ..Default::default()
                }),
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
