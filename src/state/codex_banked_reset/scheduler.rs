use super::*;

const DISCOVERY_MS: i64 = 30 * MINUTE;
const MAX_WORKERS: usize = 4;
const REPLAN_MS: i64 = 30_000;

#[derive(Debug, Clone, Default)]
pub(super) struct Probe {
    details: Option<Arc<Value>>,
    pub(super) failures: u32,
    pub(super) retry_at: i64,
    failed_at: Option<i64>,
    pub(super) quota_pending: bool,
}

fn fetched_at(snapshot: &Value) -> i64 {
    snapshot["detailsFetchedAt"].as_i64().unwrap_or_default()
}

impl Probe {
    // The receipt and the last successful usage sample are durable. Recover
    // read-only work after restart without creating a new redemption intent.
    pub(super) fn recover_pending(mut self, account: &Account, history: &History) -> Self {
        // A successful, newer quota sample or a backwards clock correction
        // supersedes a discovery backoff. Never let it hide a new deadline.
        if let Some(failed) = self.failed_at {
            let now = now_ms_i64();
            if failed > now
                || (!self.quota_pending
                    && account.quota_refreshed_at.is_some_and(|at| at > failed)
                    && fetched_at(&codex_banked_reset_status_snapshot(account, now)) > failed)
            {
                self.failures = 0;
                self.retry_at = 0;
                self.failed_at = None;
            }
        }
        if let Some(at) = history.confirmed_at {
            if account
                .quota_refreshed_at
                .is_none_or(|observed| observed < at)
            {
                self.quota_pending = true;
            } else if self.quota_pending {
                self = Self::default();
            }
        }
        self
    }

    pub(super) fn snapshot(&self, account: &Account, now: i64) -> Value {
        let cached = codex_banked_reset_status_snapshot(account, now);
        if let Some(details) = &self.details {
            if fetched_at(details) <= now
                && (fetched_at(&cached) > now || fetched_at(details) >= fetched_at(&cached))
            {
                return (**details).clone();
            }
        }
        cached
    }

    fn fail(&mut self, now: i64, urgent: bool) {
        let delay = if urgent { 5_000 } else { MINUTE };
        let cap = if urgent { REPLAN_MS } else { DISCOVERY_MS };
        self.failed_at = Some(now);
        self.retry_at = now + (delay << self.failures.min(8)).min(cap);
        self.failures = self.failures.saturating_add(1);
    }
}

impl ResetRuntime {
    pub(super) fn probe(&self, binding: &Binding) -> Probe {
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&binding.owner)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn defer(&self, binding: &Binding, urgent: bool) {
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(binding.owner.clone())
            .or_default()
            .fail(now_ms_i64(), urgent);
    }

    pub(super) fn remember(&self, binding: &Binding, details: &Value) {
        self.probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                binding.owner.clone(),
                Probe {
                    details: Some(Arc::new(details.clone())),
                    ..Default::default()
                },
            );
    }

    pub(super) fn record_refresh(&self, binding: &Binding, failed: bool) {
        let mut probes = self.probes.lock().unwrap_or_else(|e| e.into_inner());
        if failed {
            let probe = probes.entry(binding.owner.clone()).or_default();
            probe.quota_pending = true;
            probe.fail(now_ms_i64(), false);
        } else {
            probes.remove(&binding.owner);
        }
        self.wake.notify_one();
    }
}

pub(super) struct Plan {
    pub(super) wake_at: i64,
    pub(super) execute_at: Option<i64>,
    deadline: i64,
}

// Only the local clock and snapshots are read here. A wakeup never authorizes a
// spend. Even an already-due plan must go through the locked detail check.
pub(super) fn plan(
    binding: &Binding,
    policy: &ResetPolicy,
    account: &Account,
    history: &History,
    probe: &Probe,
    now: i64,
) -> Plan {
    let snapshot = probe.snapshot(account, now);
    let fetched = fetched_at(&snapshot);
    let usable = snapshot["detailsAvailable"] == true
        && snapshot["detailsStale"] != true
        && snapshot["workspaceId"] == binding.workspace
        && fetched > 0
        && fetched <= now;
    let discovery = if usable {
        fetched.saturating_add(DISCOVERY_MS)
    } else {
        now
    };
    let mut wake_at = discovery;
    let mut execute_at = None;
    let mut deadline = i64::MAX;
    if let Some(credit) = history.candidate(binding, &snapshot, now, u32::MAX) {
        deadline = credit.expires_at_ms;
        let execution = deadline - i64::from(policy.lead_minutes) * MINUTE;
        let preflight = (execution - 2 * MINUTE).min(deadline - 5 * MINUTE);
        wake_at = discovery.min(if fetched < preflight {
            preflight
        } else {
            execution
        });
        let at = execution
            .max(history.protected_until)
            .max(probe.retry_at)
            .max(now);
        execute_at = (at < deadline).then_some(at);
    }
    wake_at = wake_at
        .max(history.protected_until)
        .max(probe.retry_at)
        .max(now);
    if probe.quota_pending {
        wake_at = probe.retry_at.max(now);
        execute_at = None;
    }
    Plan {
        wake_at,
        execute_at,
        deadline,
    }
}

impl ServerStateInner {
    pub(super) async fn scheduled_resets(
        &self,
        running: &BTreeSet<String>,
        now: i64,
    ) -> (Vec<(i64, Automatic)>, i64) {
        let mut next = now + REPLAN_MS;
        let mut due = Vec::new();
        if self.credential_persistence_degraded() {
            return (due, next);
        }
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        let mut owners = BTreeSet::new();
        for account in &accounts.accounts {
            if account.provider_type != ProviderType::CodexOAuth {
                continue;
            }
            let id = &account.id;
            let Some(binding) = Binding::new(account, &accounts) else {
                continue;
            };
            let Some(auth) = Automatic::scheduled(binding, &providers, &accounts, &shares) else {
                continue;
            };
            owners.insert(auth.binding.owner.clone());
            if running.contains(id) {
                continue;
            }
            let history = History::read(&auth.binding, &shares.quota_cycle_ledger);
            if history.blocked {
                continue;
            }
            let probe = self
                .codex_reset_runtime
                .probe(&auth.binding)
                .recover_pending(account, &history);
            let work = plan(&auth.binding, &auth.policy, account, &history, &probe, now);
            if work.wake_at <= now {
                due.push((work.deadline, auth));
            } else {
                next = next.min(work.wake_at);
            }
        }
        self.codex_reset_runtime
            .probes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|owner, p| {
                owners.contains(owner)
                    || p.retry_at > now
                    || p.details
                        .as_ref()
                        .is_some_and(|v| fetched_at(v) > now - DISCOVERY_MS)
            });
        due.sort_by_key(|(deadline, _)| *deadline);
        (due, next)
    }
}

pub fn spawn_codex_banked_resets(state: ServerState) {
    tokio::spawn(async move {
        let mut shutdown = state.subscribe_shutdown();
        let mut active = BTreeSet::new();
        let mut workers = futures_util::stream::FuturesUnordered::new();
        while !*shutdown.borrow() {
            if state.market_workspace.moves.enter().is_none() {
                // A started check still holds its permit, so keep driving it.
                tokio::select! {
                    _ = shutdown.changed() => break,
                    Some(id) = workers.next(), if !workers.is_empty() => { active.remove(&id); },
                    _ = sleep(Duration::from_secs(3)) => {},
                }
                continue;
            }
            let now = now_ms_i64();
            let (due, next) = state.scheduled_resets(&active, now).await;
            for (deadline, auth) in due.into_iter().take(MAX_WORKERS - workers.len()) {
                active.insert(auth.binding.id.clone());
                let state = state.clone();
                workers.push(Box::pin(async move {
                    let Some(_permit) = state.market_workspace.moves.enter() else {
                        return auth.binding.id;
                    };
                    if state.run_reset_check(&auth).await.is_err() {
                        let now = now_ms_i64();
                        let urgent =
                            deadline.saturating_sub(now) <= (i64::from(auth.lead) + 2) * MINUTE;
                        state.codex_reset_runtime.defer(&auth.binding, urgent);
                        tracing::warn!("Codex banked reset check deferred");
                    }
                    auth.binding.id
                }));
            }
            let wait = (next - now_ms_i64()).clamp(1, REPLAN_MS) as u64;
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = state.codex_reset_runtime.wake.notified() => {},
                Some(id) = workers.next(), if !workers.is_empty() => { active.remove(&id); },
                _ = sleep(Duration::from_millis(wait)) => {},
            }
        }
        // Let already dispatched requests record their receipts on clean shutdown.
        while workers.next().await.is_some() {}
    });
}
