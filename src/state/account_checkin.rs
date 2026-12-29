//! Account-scoped scheduled maintenance. Storage transactions never span HTTP.
use super::*;
use crate::clients::oauth::codebuddy::{query_checkin_status, submit_checkin, CheckinFailure};
use crate::domain::accounts::checkin::{
    self, AccountCheckin, CheckinOutcome, CheckinStatus, CheckinView,
};

/// Only saved, enabled surfaces with the current identity generation can
/// authorize a scheduled submission. Never infer it from login preferences.
fn enabled_bindings(providers: &ProviderStore) -> impl Iterator<Item = (ProviderType, &str, u64)> {
    providers
        .providers
        .iter()
        .filter(|p| {
            p.provider_type.is_buddy_oauth()
                && crate::domain::providers::bundle::surface_enabled(&p.provider)
        })
        .filter_map(|p| {
            crate::domain::providers::runtime::managed_account_binding_with_generation(p)
                .filter(|(product, _, _)| *product == p.provider_type)
        })
}

fn is_bound(providers: &ProviderStore, account: &Account) -> bool {
    enabled_bindings(providers).any(|binding| {
        binding
            == (
                account.provider_type,
                account.id.as_str(),
                account.auth_identity_generation,
            )
    })
}

/// Growth activities remain exclusive to WorkBuddy.
pub(super) fn bindings(providers: &ProviderStore) -> BTreeSet<(&str, u64)> {
    enabled_bindings(providers)
        .filter_map(|(product, id, generation)| {
            (product == ProviderType::WorkBuddyOAuth).then_some((id, generation))
        })
        .collect()
}

fn missing_defaults(
    providers: &ProviderStore,
    store: &AccountStore,
) -> Vec<(String, AccountCheckin, bool)> {
    let bound: BTreeSet<_> = enabled_bindings(providers)
        .map(|(p, id, g)| (p.as_str(), id, g))
        .collect();
    store
        .accounts
        .iter()
        .filter_map(|a| {
            if !bound.contains(&(
                a.provider_type.as_str(),
                a.id.as_str(),
                a.auth_identity_generation,
            )) {
                return None;
            }
            let initial = AccountCheckin {
                principal: checkin::principal(a)?,
                international: checkin::international(a),
                ..Default::default()
            };
            let record = store
                .buddy_checkins
                .get(&a.id)
                .filter(|r| r.matches(a))
                .unwrap_or(&initial);
            let needs_checkin = !record.enabled && record.policy_enabled(a, true);
            // Daily billing check-in and the activity calendar have independent
            // policies. A user can turn either one off without affecting the other.
            let needs_streak = !initial.international
                && a.provider_type == ProviderType::WorkBuddyOAuth
                && store
                    .workbuddy_activities
                    .get(&a.id)
                    .is_none_or(|r| r.principal != initial.principal || r.needs_streak_defaults());
            (needs_checkin || needs_streak).then(|| (a.id.clone(), initial, needs_streak))
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CheckinControlError {
    #[error("account not found")]
    NotFound,
    #[error("account or check-in policy changed; reload and retry")]
    Conflict,
    #[error("unsupported account check-in or unverified schedule")]
    Unsupported,
    #[error("account check-in is busy or waiting for recovery")]
    Busy,
    #[error("account check-in is unavailable during shutdown or degraded persistence")]
    Unavailable,
}

#[derive(Clone)]
pub(super) struct CheckinFence {
    pub(super) account: Account,
    incarnation: u64,
}

impl CheckinFence {
    pub(super) fn current<'a>(&self, store: &'a AccountStore) -> anyhow::Result<&'a Account> {
        let a = store
            .accounts
            .iter()
            .find(|a| a.id == self.account.id)
            .ok_or(CheckinControlError::Conflict)?;
        anyhow::ensure!(
            store.account_incarnation(&a.id) == Some(self.incarnation)
                && a.provider_type == self.account.provider_type
                && a.auth_identity_generation == self.account.auth_identity_generation
                && crate::domain::codebuddy::CodeBuddyAccountProfile::parse_for(
                    a.provider_type,
                    a.profile.as_ref()
                )
                .ok()
                .map(|p| p.domain)
                    == crate::domain::codebuddy::CodeBuddyAccountProfile::parse_for(
                        self.account.provider_type,
                        self.account.profile.as_ref()
                    )
                    .ok()
                    .map(|p| p.domain)
                && checkin::principal(a) == checkin::principal(&self.account),
            CheckinControlError::Conflict
        );
        Ok(a)
    }
}

impl ServerStateInner {
    /// Run after publishing a Provider change, and reconcile on startup or
    /// after restore. A failed write is retried by the next worker pass.
    pub(super) async fn ensure_checkin_defaults_under_reference_guard(&self) -> anyhow::Result<()> {
        let missing = {
            let providers = self.providers.read().await;
            let store = self.accounts.read().await;
            missing_defaults(&providers, &store)
        };
        if missing.is_empty() {
            return Ok(());
        }
        self.mutate_accounts_immediate_under_reference_guard(|store| {
            for (id, initial, needs_streak) in missing {
                if needs_streak {
                    let activities = store.workbuddy_activities.entry(id.clone()).or_default();
                    if activities.principal != initial.principal {
                        *activities = Default::default();
                        activities.principal.clone_from(&initial.principal);
                    }
                    activities.apply_streak_defaults();
                }
                let record = store.buddy_checkins.entry(id).or_default();
                if record.principal != initial.principal
                    || record.international != initial.international
                {
                    *record = initial;
                }
                if record.revision == 0 {
                    record.enabled = true;
                }
            }
        })
        .await
    }

    pub(crate) async fn account_checkin_view(
        &self,
        id: &str,
        generation: u64,
    ) -> anyhow::Result<CheckinView> {
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let account = accounts
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or(CheckinControlError::NotFound)?;
        anyhow::ensure!(
            account.auth_identity_generation == generation,
            CheckinControlError::Conflict
        );
        Ok(CheckinView::new(
            account,
            accounts.buddy_checkins.get(id),
            is_bound(&providers, account),
            now_ms_i64(),
        ))
    }

    pub(crate) async fn set_account_checkin_policy(
        &self,
        id: &str,
        generation: u64,
        revision: u64,
        enabled: bool,
        time: &str,
    ) -> anyhow::Result<CheckinView> {
        anyhow::ensure!(checkin::valid_time(time), "check-in time must be HH:mm");
        let _references = self.reference_mutations.lock().await;
        let bound_products: Vec<_> = enabled_bindings(&*self.providers.read().await)
            .filter_map(|(p, aid, g)| (aid == id && g == generation).then_some(p))
            .collect();
        let now = now_ms_i64();
        self.try_mutate_accounts_immediate_under_reference_guard(|store| {
            let account = store
                .accounts
                .iter()
                .find(|a| a.id == id)
                .cloned()
                .ok_or(CheckinControlError::NotFound)?;
            anyhow::ensure!(
                account.auth_identity_generation == generation,
                CheckinControlError::Conflict
            );
            let principal = checkin::principal(&account).ok_or(CheckinControlError::Unsupported)?;
            let bound = bound_products.contains(&account.provider_type);
            let intl = checkin::international(&account);
            let initial = AccountCheckin {
                international: intl,
                principal,
                ..Default::default()
            };
            let current = store
                .buddy_checkins
                .get(id)
                .filter(|r| r.matches(&account))
                .unwrap_or(&initial);
            anyhow::ensure!(
                !intl || !enabled || (bound && current.can_schedule(&account)),
                CheckinControlError::Unsupported
            );
            anyhow::ensure!(current.revision == revision, CheckinControlError::Conflict);
            let record = store.buddy_checkins.entry(id.into()).or_default();
            if !record.matches(&account) {
                *record = initial;
            }
            record.enabled = enabled;
            record.time = time.into();
            record.revision = record.revision.saturating_add(1);
            Ok(CheckinView::new(&account, Some(record), bound, now))
        })
        .await?
    }

    /// The owned task persists its receipt even if an HTTP caller disconnects.
    pub(crate) async fn run_account_checkin(
        self: &Arc<Self>,
        id: String,
        generation: u64,
    ) -> anyhow::Result<CheckinView> {
        let state = self.clone();
        tokio::spawn(async move { state.execute_account_checkin(&id, generation, false).await })
            .await?
    }

    pub(super) async fn checkin_fence(
        &self,
        id: &str,
        generation: u64,
    ) -> anyhow::Result<CheckinFence> {
        let accounts = self.accounts.read().await;
        let account = accounts
            .accounts
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or(CheckinControlError::NotFound)?;
        anyhow::ensure!(
            account.auth_identity_generation == generation,
            CheckinControlError::Conflict
        );
        anyhow::ensure!(
            checkin::unsupported_reason(&account).is_none(),
            CheckinControlError::Unsupported
        );
        Ok(CheckinFence {
            incarnation: accounts
                .account_incarnation(id)
                .ok_or(CheckinControlError::Conflict)?,
            account,
        })
    }

    pub(super) async fn checkin_file_lock(&self, id: &str) -> anyhow::Result<std::fs::File> {
        let directory = self.config_dir.join(".workbuddy-checkin-locks");
        let path = directory.join(format!(
            "{}.lock",
            hex::encode(Sha256::digest(id.as_bytes()))
        ));
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(directory)?;
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)?;
            fs2::FileExt::try_lock_exclusive(&file).map_err(|_| CheckinControlError::Busy)?;
            Ok(file)
        })
        .await?
    }

    async fn execute_account_checkin(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        automatic: bool,
    ) -> anyhow::Result<CheckinView> {
        self.checkin_step(id, generation, automatic, false).await
    }

    pub(crate) async fn check_account_checkin_status(
        self: &Arc<Self>,
        id: String,
        generation: u64,
    ) -> anyhow::Result<CheckinView> {
        let state = self.clone();
        tokio::spawn(async move { state.checkin_step(&id, generation, false, true).await }).await?
    }

    async fn checkin_step(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        automatic: bool,
        status_only: bool,
    ) -> anyhow::Result<CheckinView> {
        anyhow::ensure!(
            !self.is_shutting_down() && !self.credential_persistence_degraded(),
            CheckinControlError::Unavailable
        );
        let fence = self.checkin_fence(id, generation).await?;
        let product = fence.account.provider_type;
        let _operation_lock = self
            .buddy_checkin_locks
            .try_lock(product, id)
            .ok_or(CheckinControlError::Busy)?;
        let _file_lock = self.checkin_file_lock(id).await?;
        if fence.account.needs_relogin {
            return self.account_checkin_view(id, generation).await;
        }
        let references = self.reference_mutations.lock().await;
        let bound = is_bound(&*self.providers.read().await, &fence.account);
        anyhow::ensure!(
            product != ProviderType::CodeBuddyOAuth || bound,
            CheckinControlError::Unsupported
        );
        let now = now_ms_i64();
        let run = self
            .try_mutate_accounts_immediate_under_reference_guard(|store| {
                let account = fence.current(store)?.clone();
                let record =
                    store
                        .buddy_checkins
                        .entry(id.into())
                        .or_insert_with(|| AccountCheckin {
                            principal: checkin::principal(&account).unwrap_or_default(),
                            international: checkin::international(&account),
                            ..Default::default()
                        });
                anyhow::ensure!(record.matches(&account), CheckinControlError::Conflict);
                anyhow::ensure!(
                    !record.international || bound || (automatic && record.pending),
                    CheckinControlError::Unsupported
                );
                record.enabled = record.policy_enabled(&account, bound);
                if account.needs_relogin || record.confirmed_today(now) {
                    return Ok(None);
                }
                if automatic && ((!bound && !record.pending) || !record.due(&account, now)) {
                    return Ok(None);
                }
                // A crashed/uncertain submission must respect its persisted lease,
                // including Retry-After, even for repeated manual clicks.
                anyhow::ensure!(
                    record.next_retry_at.is_none_or(|at| at <= now)
                        && (record.attempt_day != record.day(now)
                            || record.attempts < checkin::CHECKIN_DAILY_ATTEMPTS),
                    CheckinControlError::Busy
                );
                let recovering = record.pending
                    && (product == ProviderType::CodeBuddyOAuth
                        || record.zone().is_none()
                        || record.attempt_day == record.day(now));
                record.begin(now);
                let status_only = status_only
                    || (automatic
                        && product == ProviderType::CodeBuddyOAuth
                        && record.schedule_zone().is_none());
                // A status-only request cannot leave a new POST to reconcile
                // if the process exits during the read.
                if product == ProviderType::CodeBuddyOAuth && !recovering && status_only {
                    record.pending = false;
                }
                Ok(Some((recovering, record.revision, status_only)))
            })
            .await??;
        drop(references);
        if let Some((recovering, revision, status_only)) = run {
            let account_ref = opaque_ref("account", id);
            let event = checkin_event(product, "started");
            tracing::info!(event, %account_ref, automatic, recovering);
            // Distinguish an unsuccessful status query from a valid observation
            // that no longer specifies a timezone, even if the POST later fails.
            let mut status_zone = None;
            let mut result = self
                .checkin_network(
                    &fence,
                    automatic,
                    revision,
                    recovering,
                    status_only,
                    &mut status_zone,
                )
                .await;
            let mut receipt = None;
            if recovering {
                if let Err(error) = &mut result {
                    if error.status == CheckinStatus::RetryableError
                        || product == ProviderType::CodeBuddyOAuth
                    {
                        // Losing status access never resolves an uncertain submission.
                        error.status = CheckinStatus::Unknown;
                    }
                }
            }
            let finished = now_ms_i64();
            // The protocol has no date-bound receipt. Never confirm another day
            // if the request crossed the scheduling clock's midnight.
            let zone = status_zone.as_ref().and_then(CheckinClock::schedule_zone);
            let crossed = if checkin::international(&fence.account) {
                zone.is_some_and(|z| {
                    chrono::DateTime::from_timestamp_millis(now)
                        .map(|t| t.with_timezone(&z).date_naive())
                        != chrono::DateTime::from_timestamp_millis(finished)
                            .map(|t| t.with_timezone(&z).date_naive())
                })
            } else {
                checkin::local_day(now) != checkin::local_day(finished)
            };
            if crossed
                && (product != ProviderType::CodeBuddyOAuth
                    || result.is_ok()
                    || result.as_ref().is_err_and(|e| e.status.confirmed()))
            {
                // A read spanning midnight must be repeated, but it must not
                // create a permanent pending submission on an unchecked account.
                let read_only = product == ProviderType::CodeBuddyOAuth
                    && !recovering
                    && matches!(
                        result,
                        Ok((CheckinStatus::Already | CheckinStatus::Unconfirmed, _))
                    );
                let status = if read_only {
                    CheckinStatus::RetryableError
                } else {
                    CheckinStatus::Unknown
                };
                result = Err(CheckinFailure::new(status, "day_changed"));
            }
            let (status, message, delay) = match result {
                Ok((status, data)) => {
                    receipt = Some(data);
                    (
                        status,
                        if status == CheckinStatus::Unconfirmed {
                            "not_checked_in"
                        } else if status == CheckinStatus::Already {
                            "already_checked_in"
                        } else {
                            "checked_in"
                        },
                        None,
                    )
                }
                Err(e) => (e.status, e.message, e.retry_after_ms),
            };
            let next_retry = self
                .try_mutate_accounts_immediate(|store| {
                    fence.current(store)?;
                    let record = store
                        .buddy_checkins
                        .get_mut(id)
                        .ok_or(CheckinControlError::Conflict)?;
                    if let Some(clock) = status_zone.filter(|_| record.international) {
                        let first_clock = product == ProviderType::CodeBuddyOAuth
                            && record.schedule_zone().is_none()
                            && clock.schedule_zone().is_some();
                        let denied = product == ProviderType::CodeBuddyOAuth
                            && clock.schedule_zone().is_none();
                        if !clock.matches(record) || denied {
                            // Includes legacy confirmations stored against a UTC fallback.
                            record.confirmed_day = None;
                            if record.enabled && !first_clock {
                                record.enabled = false;
                                record.revision = record.revision.saturating_add(1);
                            }
                        }
                        record.observed_zone = clock.site;
                        record.beijing_schedule = clock.beijing;
                        record.attempt_day = record.day(now);
                    }
                    record.finish(
                        CheckinOutcome {
                            receipt,
                            status,
                            at_ms: finished,
                            message: message.into(),
                        },
                        delay,
                    );
                    Ok::<_, anyhow::Error>(record.next_retry_at)
                })
                .await??;
            let event = checkin_event(
                product,
                if status.confirmed() {
                    "confirmed"
                } else if next_retry.is_some() {
                    "retry"
                } else {
                    "failed"
                },
            );
            tracing::info!(event, %account_ref, ?status, reason = message, ?next_retry);
        }
        // Quota failures do not turn a confirmed check-in into a failed sign-in.
        if let Err(error) = self.refresh_checkin_resources(&fence).await {
            tracing::debug!(account_ref = %opaque_ref("account", id), error = %error, "Buddy check-in resource refresh deferred");
        }
        self.account_checkin_view(id, generation).await
    }

    async fn checkin_network(
        self: &Arc<Self>,
        fence: &CheckinFence,
        automatic: bool,
        revision: u64,
        recovering: bool,
        status_only: bool,
        status_zone: &mut Option<CheckinClock>,
    ) -> Result<(CheckinStatus, checkin::CheckinReceipt), CheckinFailure> {
        let auth_error = || {
            CheckinFailure::new(
                CheckinStatus::AuthenticationRequired,
                "authentication_required",
            )
        };
        self.refresh_managed_account_if_needed_for_generation(
            fence.account.provider_type,
            &fence.account.id,
            fence.account.auth_identity_generation,
        )
        .await
        .map_err(checkin_refresh_failure)?;
        for attempt in 0..2 {
            let guard = self
                .account_refresh_locks
                .lock(fence.account.provider_type, &fence.account.id)
                .await;
            let account = {
                let accounts = self.accounts.read().await;
                fence
                    .current(&accounts)
                    .map_err(|_| CheckinFailure::new(CheckinStatus::Error, "account_changed"))?
                    .clone()
            };
            if account.needs_relogin {
                return Err(auth_error());
            }
            let http = self.http_client().await;
            let result = match query_checkin_status(&http, &account).await {
                Ok((true, zone, data)) => {
                    *status_zone = Some(CheckinClock::observed(&account, zone));
                    Ok((CheckinStatus::Already, data))
                }
                Ok((false, zone, data)) => {
                    let clock = status_zone.insert(CheckinClock::observed(&account, zone));
                    if recovering {
                        // A negative response alone does not prove an earlier POST was lost.
                        return Err(CheckinFailure::new(
                            CheckinStatus::Unknown,
                            "awaiting_confirmation",
                        ));
                    }
                    if status_only {
                        return Ok((CheckinStatus::Unconfirmed, data));
                    }
                    let providers = self.providers.read().await;
                    let accounts = self.accounts.read().await;
                    let current = fence.current(&accounts).map_err(|_| {
                        CheckinFailure::new(CheckinStatus::Error, "account_changed")
                    })?;
                    // A repeated click from an older client after an undated
                    // confirmation can only recheck status. A separate action
                    // is required once the negative observation is persisted.
                    if accounts.buddy_checkins.get(&account.id).is_some_and(|r| {
                        r.international
                            && r.schedule_zone().is_none()
                            && r.last_result
                                .as_ref()
                                .is_some_and(|last| last.status.confirmed())
                    }) {
                        return Ok((CheckinStatus::Unconfirmed, data));
                    }
                    if !native_refresh_snapshot_matches(current, &account) {
                        return Err(CheckinFailure::new(
                            CheckinStatus::RetryableError,
                            "credentials_changed",
                        ));
                    }
                    let bound = is_bound(&providers, current);
                    let record = accounts.buddy_checkins.get(&account.id);
                    let same_clock =
                        clock.schedule_zone().is_some() && record.is_some_and(|r| clock.matches(r));
                    let manual_first =
                        !automatic && record.is_some_and(|r| r.schedule_zone().is_none());
                    if account.provider_type == ProviderType::CodeBuddyOAuth
                        && ((!same_clock && !manual_first)
                            || record.is_some_and(|r| r.attempt_day != r.day(now_ms_i64())))
                    {
                        // A first automatic read, changed clock or new day can only observe.
                        return Ok((CheckinStatus::Unconfirmed, data));
                    }
                    let allowed = !self.is_shutting_down()
                        && !self.credential_persistence_degraded()
                        && !current.needs_relogin
                        && (!checkin::international(&account)
                            || (bound && (!automatic || same_clock)))
                        && (!automatic
                            || (bound
                                && record.is_some_and(|r| r.enabled && r.revision == revision)));
                    drop(accounts);
                    drop(providers);
                    if !allowed {
                        return Err(CheckinFailure::new(
                            CheckinStatus::Error,
                            "operation_cancelled",
                        ));
                    }
                    submit_checkin(&http, &account)
                        .await
                        .map(|receipt| (CheckinStatus::Success, receipt))
                }
                Err(e) => Err(e),
            };
            if !recovering
                && account.provider_type == ProviderType::CodeBuddyOAuth
                && result
                    .as_ref()
                    .is_err_and(|e| e.status.blocks_codebuddy_schedule(e.message))
            {
                // Explicit restrictions on either endpoint revoke the schedule.
                *status_zone = Some(CheckinClock::default());
            }
            if result
                .as_ref()
                .is_err_and(|e| e.status == CheckinStatus::AuthenticationRequired)
                && attempt == 0
            {
                guard.release();
                self.refresh_managed_account_now_for_generation(
                    account.provider_type,
                    &account.id,
                    account.auth_identity_generation,
                )
                .await
                .map_err(checkin_refresh_failure)?;
                // Always query again after auth recovery, never blindly re-POST.
                continue;
            }
            return result;
        }
        Err(auth_error())
    }

    async fn refresh_checkin_resources(
        self: &Arc<Self>,
        fence: &CheckinFence,
    ) -> anyhow::Result<()> {
        if fence.account.provider_type == ProviderType::CodeBuddyOAuth
            && !is_bound(&*self.providers.read().await, &fence.account)
        {
            return Ok(());
        }
        let now = now_ms_i64();
        let needed = {
            let accounts = self.accounts.read().await;
            if fence.current(&accounts)?.needs_relogin {
                return Ok(());
            }
            accounts
                .buddy_checkins
                .get(&fence.account.id)
                .is_some_and(|r| {
                    r.quota_pending
                        && r.quota_attempts < 6
                        && r.quota_retry_at.is_some_and(|at| at <= now)
                })
        };
        if !needed || self.is_shutting_down() || self.credential_persistence_degraded() {
            return Ok(());
        }
        // Persist the independent quota retry budget before refresh/network,
        // so crashes and token refresh failures cannot create a tight loop.
        self.try_mutate_accounts_immediate(|store| {
            fence.current(store)?;
            let record = store
                .buddy_checkins
                .get_mut(&fence.account.id)
                .ok_or(CheckinControlError::Conflict)?;
            record.quota_attempts = record.quota_attempts.saturating_add(1);
            record.quota_retry_at =
                (record.quota_attempts < 6).then_some(now.saturating_add(15 * 60_000));
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        self.refresh_managed_account_if_needed_for_generation(
            fence.account.provider_type,
            &fence.account.id,
            fence.account.auth_identity_generation,
        )
        .await
        .map_err(|_| anyhow::anyhow!("Buddy resource refresh authentication unavailable"))?;
        let _guard = self
            .account_refresh_locks
            .lock(fence.account.provider_type, &fence.account.id)
            .await;
        let account = {
            let accounts = self.accounts.read().await;
            fence.current(&accounts)?.clone()
        };
        if account.needs_relogin {
            return Ok(());
        }
        let http = self.http_client().await;
        let timeout =
            Duration::from_millis(self.oauth_quota_refresh_timeout_ms().await.max(1_000) as u64);
        let result = crate::clients::oauth::quota::refresh_buddy_resources_only(
            &http, &account, now, timeout,
        )
        .await;
        let updated = self
            .try_mutate_accounts_immediate(|store| {
                fence.current(store)?;
                let current = store
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == account.id)
                    .ok_or(CheckinControlError::Conflict)?;
                anyhow::ensure!(
                    quota_refresh_snapshot_matches(current, &account),
                    CheckinControlError::Conflict
                );
                let record = store
                    .buddy_checkins
                    .get_mut(&account.id)
                    .ok_or(CheckinControlError::Conflict)?;
                match result {
                    Ok(update) => {
                        // Only package fields: do not clear inference cooldown,
                        // authentication failures or unrelated refresh diagnostics.
                        current.quota = update.quota;
                        current.quota_percent = update.quota_percent;
                        current.quota_refreshed_at = update.quota_refreshed_at;
                        record.quota_pending = false;
                        record.quota_retry_at = None;
                        Ok(Some(current.clone()))
                    }
                    Err(_) => {
                        record.quota_retry_at =
                            (record.quota_attempts < 6).then_some(now.saturating_add(15 * 60_000));
                        Ok(None)
                    }
                }
            })
            .await??;
        if let Some(updated) = updated {
            self.refresh_account_runtime_metadata_if_changed(&account, &updated)
                .await?;
            emit_oauth_quota_updated(self, &updated, true);
        }
        Ok(())
    }
}

// None in checkin_network means no observation. An empty clock means the
// previous capability was lost. A local clock never becomes a site observation.
#[derive(Default)]
struct CheckinClock {
    site: Option<String>,
    beijing: bool,
}

impl CheckinClock {
    fn observed(account: &Account, site: Option<String>) -> Self {
        Self {
            beijing: account.provider_type == ProviderType::CodeBuddyOAuth && site.is_none(),
            site,
        }
    }
    fn matches(&self, record: &AccountCheckin) -> bool {
        self.site == record.observed_zone && self.beijing == record.beijing_schedule
    }
    fn schedule_zone(&self) -> Option<chrono_tz::Tz> {
        if self.beijing {
            Some(chrono_tz::Asia::Shanghai)
        } else {
            self.site.as_deref()?.parse().ok()
        }
    }
}

fn checkin_event(product: ProviderType, action: &str) -> String {
    let prefix = if product == ProviderType::CodeBuddyOAuth {
        "codebuddy"
    } else {
        "workbuddy"
    };
    format!("{prefix}.checkin.{action}")
}

fn checkin_refresh_failure(error: ManagedAccountRefreshError) -> CheckinFailure {
    match error {
        ManagedAccountRefreshError::Refresh {
            status_code: 408 | 429 | 500..=599,
            retry_after_ms,
            ..
        } => {
            let mut failure =
                CheckinFailure::new(CheckinStatus::RetryableError, "oauth_refresh_unavailable");
            failure.retry_after_ms = retry_after_ms;
            failure
        }
        ManagedAccountRefreshError::CredentialPersistenceDegraded => {
            CheckinFailure::new(CheckinStatus::RetryableError, "persistence_unavailable")
        }
        _ => CheckinFailure::new(
            CheckinStatus::AuthenticationRequired,
            "authentication_required",
        ),
    }
}

#[cfg(test)]
mod tests;

pub fn spawn_account_checkin(state: ServerState) {
    tokio::spawn(async move {
        let mut shutdown = state.subscribe_shutdown();
        let mut observed = BTreeMap::new();
        loop {
            if *shutdown.borrow() {
                break;
            }
            let Some(permit) = state.market_workspace.moves.enter() else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            if !state.credential_persistence_degraded() {
                let _references = state.reference_mutations.lock().await;
                if let Err(error) = state.ensure_checkin_defaults_under_reference_guard().await {
                    tracing::warn!(%error, "Buddy check-in defaults deferred");
                }
            }
            let now = now_ms_i64();
            // Keep the minute reconciliation pass, but wake at the first future
            // check-in so different seconds don't get batched on the same tick.
            let mut wake_at = now.saturating_add(60_000);
            let mut consider = |view: &CheckinView| {
                if let Some(at) = view.next_scheduled_at.filter(|&at| at > now) {
                    wake_at = wake_at.min(at);
                }
            };
            let (due, quotas) = {
                let providers = state.providers.read().await;
                let bound: BTreeSet<_> = enabled_bindings(&providers)
                    .map(|(p, id, g)| (p.as_str(), id, g))
                    .collect();
                let store = state.accounts.read().await;
                let mut due = Vec::new();
                let mut quotas = Vec::new();
                let mut current = BTreeMap::new();
                for a in &store.accounts {
                    let Some(r) = store.buddy_checkins.get(&a.id).filter(|r| r.matches(a)) else {
                        continue;
                    };
                    let key = (a.id.clone(), a.auth_identity_generation);
                    let active = bound.contains(&(
                        a.provider_type.as_str(),
                        a.id.as_str(),
                        a.auth_identity_generation,
                    ));
                    let view = CheckinView::new(a, Some(r), active, now);
                    consider(&view);
                    let schedule = (view.pause_reason, view.next_scheduled_at);
                    if observed.get(&key) != Some(&schedule) {
                        let event = checkin_event(
                            a.provider_type,
                            if view.pause_reason.is_some() {
                                "paused"
                            } else if observed.get(&key).is_some_and(|(pause, _)| pause.is_some()) {
                                "resumed"
                            } else {
                                "scheduled"
                            },
                        );
                        tracing::info!(event, account_ref = %opaque_ref("account", &a.id),
                            reason = ?view.pause_reason, next_at = ?view.next_scheduled_at);
                    }
                    let can_query = active || a.provider_type == ProviderType::WorkBuddyOAuth;
                    if due.len() < 16 && can_query && (active || r.pending) && r.due(a, now) {
                        due.push(key.clone());
                    }
                    if quotas.len() < 16
                        && can_query
                        && !a.needs_relogin
                        && r.quota_pending
                        && r.quota_attempts < 6
                        && r.quota_retry_at.is_some_and(|at| at <= now)
                    {
                        quotas.push(key.clone());
                    }
                    current.insert(key, schedule);
                }
                observed = current;
                (due, quotas)
            };
            for (id, generation) in due {
                if state.is_shutting_down() {
                    return;
                }
                match state.execute_account_checkin(&id, generation, true).await {
                    // A clock discovery can establish a schedule within this minute.
                    Ok(view) => consider(&view),
                    Err(error) => {
                        tracing::debug!(account_ref = %opaque_ref("account", &id), error = %error, "Buddy automatic check-in deferred");
                    }
                }
            }
            for (id, generation) in quotas {
                if state.is_shutting_down() {
                    return;
                }
                if let Ok(fence) = state.checkin_fence(&id, generation).await {
                    if let Some(_guard) = state
                        .buddy_checkin_locks
                        .try_lock(fence.account.provider_type, &id)
                    {
                        let _ = state.refresh_checkin_resources(&fence).await;
                    }
                }
            }
            drop(permit);
            tokio::select! {
                _ = sleep_until_wall_clock_ms(wake_at) => {},
                _ = shutdown.changed() => break,
            }
        }
    });
}
