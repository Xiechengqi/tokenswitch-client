//! Durable, single-step WorkBuddy activity operations. Neither UI polling nor inference
//! dispatches external actions. A pending operation survives cancellation and restart.
use super::account_checkin::{bindings, CheckinFence};
use super::*;
use crate::clients::oauth::codebuddy::activities::{Client, Failure, ReadSet};
use crate::domain::accounts::{checkin, workbuddy_rewards::*};
use serde_json::{json, Value};

// The backup can predate real consumption. Reuse the durable restore fence so
// an interrupted restore pauses automations before the next startup as well.
pub(super) fn pause_restored(store: &mut AccountStore, now: i64) -> bool {
    let mut changed = false;
    // A backup can predate either automation and lack a policy entirely.
    // Install a disabled revision before startup reconciles active bindings.
    for account in &store.accounts {
        let Some(principal) = checkin::principal(account) else {
            continue;
        };
        if account.provider_type == ProviderType::WorkBuddyOAuth {
            if !checkin::international(account) {
                store
                    .workbuddy_activities
                    .entry(account.id.clone())
                    .or_insert_with(|| Activities {
                        principal,
                        ..Default::default()
                    });
            }
            continue;
        }
        let record = store
            .buddy_checkins
            .entry(account.id.clone())
            .or_insert_with(|| checkin::AccountCheckin {
                principal,
                international: true,
                ..Default::default()
            });
        if record.revision == 0 && !record.enabled && !record.beijing_schedule {
            record.revision = 1;
            record.observed_zone = None;
            changed = true;
        }
    }
    for r in store
        .buddy_checkins
        .values_mut()
        .filter(|r| r.international && (r.enabled || r.beijing_schedule))
    {
        r.enabled = false;
        r.observed_zone = None;
        r.beijing_schedule = false;
        r.revision = r.revision.saturating_add(1);
        changed = true;
    }
    for r in store.workbuddy_activities.values_mut() {
        r.policy = Policy::default();
        r.revision = r.revision.saturating_add(1);
        r.version = r.version.saturating_add(1);
        r.snapshot = Snapshot::default();
        r.refresh_due = false;
        r.next_at = now;
        r.last_error = Some("restored".to_string());
        r.regular_budget = Some((checkin::local_day(now), 0));
        r.event_budget = r.regular_budget.clone();
        changed = true;
    }
    changed
}

pub(crate) enum ActivityCommand {
    Read(Option<String>),
    Policy(u64, Policy),
    Refresh(bool),
    Perform {
        id: String,
        revision: u64,
        version: u64,
        choice: Choice,
        agreement_confirmation: Option<String>,
    },
    Tick,
}

fn view(r: &Activities, bound: bool) -> Value {
    let now = now_ms_i64();
    let mut history = r.history.iter().rev().take(30).collect::<Vec<_>>();
    history.extend(
        r.history
            .iter()
            .rev()
            .skip(30)
            .filter(|op| op.outcome == Outcome::Pending),
    );
    let scheduled = bound && (r.refresh_due || r.policy.active())
        || history.iter().any(|o| o.outcome == Outcome::Pending);
    // The UI uses presence of the boolean to distinguish older servers.
    let mut policy = json!(r.policy);
    policy["autoAdopt"] = json!(r.policy.auto_adopt);
    policy["adoptionAgreementConfirmed"] = json!(false);
    json!({"revision":r.revision,"version":r.version,"bound":bound,"snapshot":r.snapshot,"policy":policy,
        "adoptionStatus": r.adoption_status(now), "agreementVersion": FIRST_BUDDY_TERMS,
        "history":history,"choices":if bound{r.choices(now)}else{vec![]},"nextAt":if scheduled {r.next_at.max(r.retry_at)}else{0},"refreshDue":r.refresh_due,
        "retryAt":r.retry_at,"quotaPending":r.quota_pending,"lastError":r.last_error})
}

fn current<'a>(
    store: &'a mut AccountStore,
    fence: &CheckinFence,
) -> anyhow::Result<&'a mut Activities> {
    let account = fence.current(store)?;
    let principal = checkin::principal(account).ok_or(CheckinControlError::Unsupported)?;
    let r = store
        .workbuddy_activities
        .entry(fence.account.id.clone())
        .or_default();
    if r.principal != principal {
        *r = Activities {
            principal,
            ..Default::default()
        }
    }
    Ok(r)
}

impl ServerStateInner {
    pub(crate) async fn workbuddy_activity(
        self: &Arc<Self>,
        id: String,
        generation: u64,
        command: ActivityCommand,
    ) -> anyhow::Result<Value> {
        if let ActivityCommand::Read(ref one) = command {
            let fence = self.checkin_fence(&id, generation).await?;
            anyhow::ensure!(
                !checkin::international(&fence.account),
                CheckinControlError::Unsupported
            );
            let providers = self.providers.read().await;
            let bound = bindings(&providers).contains(&(id.as_str(), generation));
            let accounts = self.accounts.read().await;
            let a = fence.current(&accounts)?;
            let empty = Activities::default();
            let r = accounts
                .workbuddy_activities
                .get(&id)
                .filter(|v| Some(&v.principal) == checkin::principal(a).as_ref())
                .unwrap_or(&empty);
            return if let Some(op) = one {
                Ok(json!(r
                    .history
                    .iter()
                    .find(|o| o.id == *op)
                    .ok_or(CheckinControlError::NotFound)?))
            } else {
                Ok(view(r, bound && !a.needs_relogin))
            };
        }
        let state = self.clone();
        tokio::spawn(async move { state.activity_step(&id, generation, command).await }).await?
    }

    async fn activity_step(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        command: ActivityCommand,
    ) -> anyhow::Result<Value> {
        anyhow::ensure!(
            !self.is_shutting_down() && !self.credential_persistence_degraded(),
            CheckinControlError::Unavailable
        );
        let fence = self.checkin_fence(id, generation).await?;
        anyhow::ensure!(
            !checkin::international(&fence.account),
            CheckinControlError::Unsupported
        );
        let bound = bindings(&*self.providers.read().await).contains(&(id, generation));
        // Policy changes can cancel work before dispatch, including while a read is in flight.
        if let ActivityCommand::Policy(revision, policy) = command {
            let _refs = self.reference_mutations.lock().await;
            let bound = bindings(&*self.providers.read().await).contains(&(id, generation));
            anyhow::ensure!(
                policy.valid()
                    && !policy.adoption_agreement_confirmed
                    && (bound || !policy.active()),
                CheckinControlError::Unsupported
            );
            return self
                .try_mutate_accounts_immediate_under_reference_guard(|store| {
                    let r = current(store, &fence)?;
                    anyhow::ensure!(revision == r.revision, CheckinControlError::Conflict);
                    anyhow::ensure!(
                        !policy.auto_adopt || !r.adopted(),
                        CheckinControlError::Conflict
                    );
                    if r.policy.destination != policy.destination {
                        r.departed = false;
                    }
                    anyhow::ensure!(
                        r.last_error.as_deref() != Some("restored") || !policy.active(),
                        CheckinControlError::Conflict
                    );
                    r.policy = policy;
                    r.revision += 1;
                    r.next_at = now_ms_i64();
                    Ok(view(r, bound))
                })
                .await?;
        }
        let _action = self
            .buddy_checkin_locks
            .try_lock(ProviderType::WorkBuddyOAuth, id)
            .ok_or(CheckinControlError::Busy)?;
        let _file = self.checkin_file_lock(id).await?;
        let before = {
            let accounts = self.accounts.read().await;
            let a = fence.current(&accounts)?;
            anyhow::ensure!(!a.needs_relogin, CheckinControlError::Unavailable);
            accounts
                .workbuddy_activities
                .get(id)
                .filter(|v| Some(&v.principal) == checkin::principal(a).as_ref())
                .cloned()
                .unwrap_or_default()
        };
        let automatic = matches!(command, ActivityCommand::Tick);
        if let ActivityCommand::Perform {
            id: request,
            version,
            revision,
            choice,
            agreement_confirmation,
        } = &command
        {
            anyhow::ensure!(
                uuid::Uuid::parse_str(request).is_ok()
                    && agreement_confirmation.as_deref()
                        == choice.requires_agreement.then_some(FIRST_BUDDY_TERMS),
                CheckinControlError::Conflict
            );
            if let Some(old) = before.history.iter().find(|o| o.id == *request) {
                anyhow::ensure!(
                    old.action == choice.action
                        && old.target == choice.target
                        && old.agreement_version == *agreement_confirmation,
                    CheckinControlError::Conflict
                );
                let mut result = view(&before, bound);
                result["operation"] = json!(old);
                return Ok(result);
            }
            anyhow::ensure!(
                before.version == *version
                    && before.revision == *revision
                    && before.choices(now_ms_i64()).contains(choice),
                CheckinControlError::Conflict
            );
        }
        let pending = before.history.iter().any(|o| o.outcome == Outcome::Pending);
        anyhow::ensure!(
            bound || automatic && (pending || before.quota_pending),
            CheckinControlError::Unsupported
        );
        let now = now_ms_i64();
        anyhow::ensure!(before.retry_at <= now, CheckinControlError::Busy);
        if automatic && before.quota_pending && before.quota_at <= now && before.quota_attempts < 6
        {
            self.activity_quota(&fence).await?;
            return Ok(Value::Null);
        }
        if automatic
            && (before.next_at > now
                || (!pending && (!(before.policy.active() || before.refresh_due) || !bound)))
        {
            return Ok(Value::Null);
        }
        if matches!(command, ActivityCommand::Refresh(_)) && now - before.snapshot.at < 15_000 {
            return Ok(view(&before, bound));
        }
        let p = &before.policy;
        let mut read = match &command {
            ActivityCommand::Refresh(event) => ReadSet {
                adoption: false,
                compare_web: true,
                tasks: true,
                streak: true,
                draw: true,
                travel: true,
                event: *event,
            },
            ActivityCommand::Tick if bound => ReadSet {
                adoption: p.auto_adopt,
                compare_web: false,
                tasks: !p.accept.is_empty() || !p.claim.is_empty(),
                streak: p.daily || p.makeup || !p.tiers.is_empty(),
                draw: p.draws > 0,
                travel: p.collect || p.destination.is_some(),
                event: p.event_draws > 0 || !p.event_tasks.is_empty(),
            },
            _ => ReadSet::default(),
        };
        if let ActivityCommand::Perform { choice, .. } = &command {
            read.include(choice.action, &choice.target);
        }
        for o in before
            .history
            .iter()
            .filter(|o| o.outcome == Outcome::Pending)
        {
            read.include(o.action, &o.target);
        }
        if before.refresh_due {
            if let Some(o) = before.history.last() {
                read.include(o.action, &o.target);
            }
        }
        let mut attempt = 0;
        let (account, snapshot) = loop {
            if attempt == 0 {
                self.refresh_managed_account_if_needed_for_generation(
                    ProviderType::WorkBuddyOAuth,
                    id,
                    generation,
                )
                .await
                .map_err(|_| CheckinControlError::Unavailable)?;
            } else {
                self.refresh_managed_account_now_for_generation(
                    ProviderType::WorkBuddyOAuth,
                    id,
                    generation,
                )
                .await
                .map_err(|_| CheckinControlError::Unavailable)?;
            }
            let account = fence.current(&*self.accounts.read().await)?.clone();
            let client = Client::new(&account).map_err(|_| CheckinControlError::Unavailable)?;
            let result =
                tokio::time::timeout(Duration::from_secs(45), client.read(now_ms_i64(), &read))
                    .await
                    .unwrap_or(Err(Failure {
                        reason: "timeout",
                        uncertain: false,
                        delay: 0,
                    }));
            match result {
                Ok(snapshot) => break (account, snapshot),
                Err(e) if e.reason == "auth" && attempt == 0 => {
                    attempt += 1;
                    continue;
                }
                Err(e) => {
                    return self
                        .try_mutate_accounts_immediate(|store| {
                            let r = current(store, &fence)?;
                            r.retry_at = now_ms_i64().saturating_add(e.delay.max(300_000));
                            r.last_error = Some(e.reason.into());
                            Ok(view(r, bound))
                        })
                        .await?
                }
            }
        };
        let _guard = self
            .account_refresh_locks
            .lock(ProviderType::WorkBuddyOAuth, id)
            .await;
        let refs = self.reference_mutations.lock().await;
        let bound = bindings(&*self.providers.read().await).contains(&(id, generation));
        let now = now_ms_i64();
        let (r, reservation, stale) = self
            .try_mutate_accounts_immediate_under_reference_guard(|store| {
                let a = fence.current(store)?;
                anyhow::ensure!(
                    native_refresh_snapshot_matches(a, &account) && !a.needs_relogin,
                    CheckinControlError::Conflict
                );
                let r = current(store, &fence)?;
                anyhow::ensure!(
                    r.revision == before.revision && r.version == before.version,
                    CheckinControlError::Conflict
                );
                r.observe(snapshot);
                let op = match command {
                    ActivityCommand::Perform { id, choice, .. } => {
                        let same = before.snapshot.scope(&choice) == r.snapshot.scope(&choice)
                            && checkin::local_day(before.snapshot.at)
                                == checkin::local_day(r.snapshot.at);
                        if !same || !bound || !r.choices(now).contains(&choice) {
                            return Ok::<_, anyhow::Error>((r.clone(), None, true));
                        }
                        Some((choice, id))
                    }
                    ActivityCommand::Tick if bound => r
                        .automatic(now)
                        .map(|c| (c, uuid::Uuid::new_v4().to_string())),
                    // A manual sync only observes. Don't postpone an enabled,
                    // actionable first task for another 30-minute interval.
                    ActivityCommand::Refresh(_) if bound && r.policy.auto_adopt => {
                        if r.automatic(now)
                            .is_some_and(|c| c.target == FIRST_BUDDY_TASK)
                        {
                            r.next_at = now;
                        }
                        None
                    }
                    _ => None,
                };
                let reservation = if let Some((choice, id)) = op {
                    Some(
                        r.reserve(choice, id, automatic, now)
                            .ok_or(CheckinControlError::Busy)?,
                    )
                } else {
                    None
                };
                Ok((r.clone(), reservation, false))
            })
            .await??;
        drop(refs);
        anyhow::ensure!(!stale, CheckinControlError::Conflict);
        let Some(mut op) = reservation else {
            return Ok(view(&r, bound));
        };
        let at = op.at;
        let allowed = async |version: u64| -> bool {
            let providers = self.providers.read().await;
            let accounts = self.accounts.read().await;
            let Ok(a) = fence.current(&accounts) else {
                return false;
            };
            !self.is_shutting_down()
                && !self.credential_persistence_degraded()
                && !a.needs_relogin
                && native_refresh_snapshot_matches(a, &account)
                && bindings(&providers).contains(&(id, generation))
                && accounts
                    .workbuddy_activities
                    .get(id)
                    .is_some_and(|v| v.revision == r.revision && v.version == version)
                && checkin::local_day(now_ms_i64()) == checkin::local_day(at)
        };
        let client = Client::new(&account).map_err(|_| CheckinControlError::Unavailable)?;
        let result = async {
            if !allowed(r.version).await {
                return Err(not_submitted("cancelled"));
            }
            if op.agreement_version.is_some() {
                // Only the explicitly confirmed manual reservation can sign.
                client.confirm_agreement(&op).await?;
                let read = ReadSet {
                    adoption: true,
                    ..Default::default()
                };
                let verified =
                    tokio::time::timeout(Duration::from_secs(45), client.read(now_ms_i64(), &read))
                        .await
                        .map_err(|_| not_submitted("agreement_unverified"))??;
                if !verified.agreement_checked
                    || verified.agreement_accepted != Some(true)
                    || !verified
                        .choices()
                        .iter()
                        .any(|c| c.action == Action::Adopt && !c.requires_agreement)
                {
                    return Err(not_submitted("agreement_unverified"));
                }
                // Persist the dispatch boundary. Before this, a crash can only
                // have affected consent. After this, recovery must never replay /first.
                let version = self
                    .try_mutate_accounts_immediate(|store| {
                        let active = current(store, &fence)?;
                        anyhow::ensure!(
                            active.revision == r.revision && active.version == r.version,
                            CheckinControlError::Conflict
                        );
                        let entry = active
                            .history
                            .iter_mut()
                            .find(|v| v.id == op.id && v.reason == "agreement_pending")
                            .ok_or(CheckinControlError::Conflict)?;
                        entry.reason = "uncertain".into();
                        active.version += 1;
                        Ok::<_, anyhow::Error>(active.version)
                    })
                    .await
                    .and_then(|v| v)
                    .map_err(|_| not_submitted("cancelled"))?;
                op.reason = "uncertain".into();
                if !allowed(version).await {
                    return Err(not_submitted("cancelled"));
                }
            }
            client.submit(&op).await
        }
        .await;
        let finished = now_ms_i64();
        let record = self
            .try_mutate_accounts_immediate(|store| {
                let r = current(store, &fence)?;
                let entry = r
                    .history
                    .iter_mut()
                    .find(|v| v.id == op.id)
                    .ok_or(CheckinControlError::Conflict)?;
                match result {
                    // Both first-task transitions require authoritative readback.
                    // Accepting the task never grants the advertised reward.
                    Ok(_) if op.action == Action::Accept && op.target == FIRST_BUDDY_TASK => {
                        entry.reason = "pending".into();
                    }
                    Ok(award) if op.action == Action::Adopt => {
                        entry.reason = "pending".into();
                        entry.award = Some(award);
                    }
                    Ok(award) => {
                        let prior = if op.action == Action::Draw {
                            r.snapshot.chances
                        } else {
                            r.snapshot.event_chances
                        };
                        let unexpected = op.action.draw()
                            && (award.prize.as_deref()==Some("unknown")
                                || award.balance.zip(prior).is_none_or(|(n,p)|n.checked_add(1)!=Some(p)));
                        entry.outcome = Outcome::Confirmed;
                        entry.reason = "confirmed".into();
                        entry.award = Some(award);
                        if unexpected {
                            if op.action == Action::Draw {
                                r.policy.draws = 0
                            } else {
                                r.policy.event_draws = 0
                            }
                            entry.reason="balance_not_decreased".into();
                            r.last_error = Some("balance_not_decreased".into());
                            r.revision += 1;
                        }
                        if op.action == Action::Depart {
                            r.departed = true;
                        }
                        if !matches!(op.action, Action::Accept | Action::Depart | Action::Makeup) {
                            r.quota_pending = true;
                            r.quota_at = finished;
                            r.quota_attempts = 0;
                        }
                    }
                    Err(mut e) => {
                        if entry.reason == "agreement_pending" {
                            // No adoption was sent. An uncertain signature can
                            // only be checked, never replayed by the scheduler.
                            e.uncertain = false;
                            if !matches!(e.reason, "auth" | "restricted" | "rate_limited" | "cancelled") {
                                e.reason = "agreement_unverified";
                            }
                        }
                        entry.outcome = if e.uncertain {
                            Outcome::Pending
                        } else {
                            Outcome::Rejected
                        };
                        entry.reason = e.reason.into();
                        r.last_error = Some(e.reason.into());
                        r.retry_at = finished.saturating_add(e.delay.max(60_000));
                    }
                }
                tracing::info!(event="workbuddy.activity.result", action=?op.action, outcome=?entry.outcome, automatic, elapsed_ms=finished.saturating_sub(op.at));
                r.refresh_due = true;
                r.snapshot.at = 0;
                r.version += 1;
                r.next_at = finished + 30_000;
                Ok::<_, anyhow::Error>(r.clone())
            })
            .await??;
        let mut result = view(&record, bound);
        result["operation"] = json!(record.history.iter().find(|v| v.id == op.id));
        Ok(result)
    }

    async fn activity_quota(self: &Arc<Self>, fence: &CheckinFence) -> anyhow::Result<()> {
        let now = now_ms_i64();
        self.try_mutate_accounts_immediate(|store| {
            let r = current(store, fence)?;
            r.quota_at = now + 900_000;
            r.quota_attempts += 1;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let id = &fence.account.id;
        let _guard = self
            .account_refresh_locks
            .lock(ProviderType::WorkBuddyOAuth, id)
            .await;
        let account = fence.current(&*self.accounts.read().await)?.clone();
        let http = self.http_client().await;
        let update = crate::clients::oauth::quota::refresh_buddy_resources_only(
            &http,
            &account,
            now,
            Duration::from_secs(15),
        )
        .await
        .map_err(|_| CheckinControlError::Unavailable)?;
        let updated = self
            .try_mutate_accounts_immediate(|store| {
                anyhow::ensure!(
                    quota_refresh_snapshot_matches(fence.current(store)?, &account),
                    CheckinControlError::Conflict
                );
                let r = current(store, fence)?;
                r.quota_pending = false;
                let a = store
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == *id)
                    .ok_or(CheckinControlError::NotFound)?;
                a.quota = update.quota;
                a.quota_percent = update.quota_percent;
                a.quota_refreshed_at = update.quota_refreshed_at;
                Ok::<_, anyhow::Error>(a.clone())
            })
            .await??;
        self.refresh_account_runtime_metadata_if_changed(&account, &updated)
            .await?;
        Ok(())
    }
}

fn not_submitted(reason: &'static str) -> Failure {
    Failure {
        reason,
        uncertain: false,
        delay: 0,
    }
}

pub fn spawn_workbuddy_activities(state: ServerState) {
    tokio::spawn(async move {
        let mut shutdown = state.subscribe_shutdown();
        loop {
            if *shutdown.borrow() {
                break;
            }
            let Some(permit) = state.market_workspace.moves.enter() else {
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            };
            let now = now_ms_i64();
            let due = {
                let providers = state.providers.read().await;
                let bound = bindings(&providers);
                let store = state.accounts.read().await;
                store
                    .accounts
                    .iter()
                    .filter_map(|a| {
                        let r = store.workbuddy_activities.get(&a.id)?;
                        let key = (a.id.as_str(), a.auth_identity_generation);
                        let due = r.next_at <= now
                            && (((r.policy.active() || r.refresh_due) && bound.contains(&key))
                                || r.history.iter().any(|op| op.outcome == Outcome::Pending));
                        (!a.needs_relogin
                            && r.retry_at <= now
                            && (due
                                || r.quota_pending && r.quota_attempts < 6 && r.quota_at <= now))
                            .then(|| (a.id.clone(), key.1))
                    })
                    .take(16)
                    .collect::<Vec<_>>()
            };
            // Bound concurrent reads across accounts. Each account still serializes with check-in.
            let mut workers = tokio::task::JoinSet::new();
            for (id, generation) in due {
                if state.is_shutting_down() {
                    return;
                }
                if workers.len() >= 4 {
                    let _ = workers.join_next().await;
                }
                let state = state.clone();
                workers.spawn(async move {
                    if state
                        .workbuddy_activity(id, generation, ActivityCommand::Tick)
                        .await
                        .is_err()
                    {
                        tracing::debug!("WorkBuddy activity deferred");
                    }
                });
            }
            while workers.join_next().await.is_some() {}
            drop(permit);
            tokio::select! {_=tokio::time::sleep(Duration::from_secs(30))=>{},_=shutdown.changed()=>break}
        }
    });
}
