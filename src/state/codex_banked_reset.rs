//! Banked Reset is a real, irreversible spend. Plans are hints only. A live
//! detail read and the durable redemption ledger guard every automatic POST.
use super::*;
use crate::clients::oauth::codex_reset_credits::{
    self as credits, AutoResetCreditCandidate, BankedResetActionError, ConsumeResetCreditResult,
    ResetCreditDetailsError,
};
use crate::clients::oauth::quota::codex_banked_reset_status_snapshot;
use crate::domain::accounts::banked_reset::{ResetMode, ResetPolicy};
use crate::domain::providers::runtime::authoritative_managed_account;
use crate::domain::sharing::quota_cycle::{QuotaCycleLedger, ResetCreditStatus};
use account_reset::codex_credit_identity;
use serde_json::json;

mod scheduler;
#[cfg(test)]
mod tests;
pub use scheduler::spawn_codex_banked_resets;
use scheduler::{plan, Probe};

const MINUTE: i64 = 60_000;
const PROTECTION_MS: i64 = 3 * MINUTE;

#[derive(Debug, Default)]
pub(super) struct ResetRuntime {
    pub(super) wake: Notify,
    probes: Mutex<BTreeMap<String, Probe>>,
    #[cfg(test)]
    upstream: std::sync::OnceLock<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    id: String,
    incarnation: u64,
    generation: u64,
    workspace: String,
    source: String,
    owner: String,
}

impl Binding {
    fn new(account: &Account, accounts: &AccountStore) -> Option<Self> {
        let source = codex_credit_identity(account, accounts)?;
        let generation = account.auth_identity_generation;
        let owner = hex::encode(Sha256::digest(format!(
            "codex-reset:v1\0{}\0{generation}\0{source}",
            account.id
        )));
        Some(Self {
            id: account.id.clone(),
            incarnation: accounts.account_incarnation(&account.id)?,
            generation,
            workspace: effective_codex_workspace_id(account)?,
            source,
            owner,
        })
    }

    fn policy(&self, accounts: &AccountStore, legacy_share: bool) -> ResetPolicy {
        ResetPolicy::effective(
            accounts.codex_reset_policies.get(&self.id),
            &self.owner,
            self.generation,
            legacy_share,
        )
    }

    fn fingerprint(&self, credit: &str) -> String {
        hex::encode(Sha256::digest(format!(
            "{}\0{}",
            self.source,
            credit.trim()
        )))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResetControl {
    pub account_id: String,
    pub incarnation: u64,
    pub generation: u64,
    pub workspace: String,
    pub provider: Option<(String, u64)>,
}

impl ResetControl {
    fn resolve(
        &self,
        providers: &ProviderStore,
        accounts: &AccountStore,
    ) -> anyhow::Result<Binding> {
        let account = accounts
            .find_for_provider(ProviderType::CodexOAuth, Some(&self.account_id))
            .context("Codex account disappeared")?;
        let binding = Binding::new(account, accounts).context("unverified Codex identity")?;
        anyhow::ensure!(
            binding.incarnation == self.incarnation
                && binding.generation == self.generation
                && binding.workspace == self.workspace,
            "Codex identity changed"
        );
        if let Some((id, revision)) = &self.provider {
            let mut max_revision = None;
            let mut bound = false;
            for stored in &providers.providers {
                if stored.provider.id != *id
                    && crate::domain::providers::bundle::bundle_id(&stored.provider)
                        != Some(id.as_str())
                {
                    continue;
                }
                max_revision = max_revision.max(Some(stored.resource.revision));
                if stored.provider_type == ProviderType::CodexOAuth {
                    anyhow::ensure!(
                        authoritative_managed_account(stored, accounts)
                            .is_some_and(|a| a.id == binding.id),
                        "Codex Provider binding changed"
                    );
                    bound = true;
                }
            }
            anyhow::ensure!(
                bound && max_revision == Some(*revision),
                "Codex Provider revision changed"
            );
        } else {
            anyhow::ensure!(
                accounts
                    .active_codex_oauth_account()
                    .is_some_and(|a| a.id == binding.id),
                "active Codex account changed"
            );
        }
        Ok(binding)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResetPolicyChange {
    pub account_id: String,
    pub workspace_id: String,
    pub identity: String,
    pub policy_revision: u64,
    pub mode: ResetMode,
    pub lead_minutes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Automatic {
    binding: Binding,
    policy: ResetPolicy,
    provider_id: String,
    provider_revision: u64,
    runtime: String,
    app: AppKind,
    share: Option<(String, u64)>,
    lead: u32,
}

fn eligible_provider(stored: &StoredProvider, accounts: &AccountStore, id: &str) -> bool {
    stored.provider_type == ProviderType::CodexOAuth
        && surface_enabled(&stored.provider)
        && authoritative_managed_account(stored, accounts)
            .is_some_and(|account| account.id == id && !account.needs_relogin)
}

fn share_provider(share: &crate::domain::sharing::shares::Share) -> Option<&str> {
    if !share.auto_consume_banked_reset {
        return None;
    }
    share
        .bindings
        .iter()
        .find(|b| b.app == AppKind::Codex)
        .map(|b| b.provider_id.as_str())
        .or_else(|| (share.app == AppKind::Codex).then_some(share.provider_id.as_str()))
}

// A paused legacy Share must not accidentally turn on an independent timer.
fn has_legacy_rule(
    account_id: &str,
    providers: &ProviderStore,
    accounts: &AccountStore,
    shares: &ShareStore,
) -> bool {
    shares.shares.iter().filter_map(share_provider).any(|id| {
        providers.providers.iter().any(|s| {
            s.app == AppKind::Codex
                && s.provider.id == id
                && s.provider_type == ProviderType::CodexOAuth
                && authoritative_managed_account(s, accounts).is_some_and(|a| a.id == account_id)
        })
    })
}

impl Automatic {
    fn scheduled(
        binding: Binding,
        providers: &ProviderStore,
        accounts: &AccountStore,
        shares: &ShareStore,
    ) -> Option<Self> {
        let legacy = !accounts.codex_reset_policies.contains_key(&binding.id)
            && has_legacy_rule(&binding.id, providers, accounts, shares);
        let policy = binding.policy(accounts, legacy);
        if policy.mode != ResetMode::BeforeExpiry {
            return None;
        }
        let stored = providers
            .providers
            .iter()
            .find(|stored| eligible_provider(stored, accounts, &binding.id))?;
        Some(Self {
            binding,
            lead: policy.lead_minutes,
            policy,
            provider_id: stored.provider.id.clone(),
            provider_revision: stored.resource.revision,
            runtime: providers
                .runtime_plan(stored.app, &stored.provider.id)?
                .runtime_fingerprint
                .clone(),
            app: stored.app,
            share: None,
        })
    }

    fn legacy(
        id: &str,
        providers: &ProviderStore,
        accounts: &AccountStore,
        shares: &ShareStore,
    ) -> Option<Self> {
        let share = shares.get(id)?;
        if !share.enabled || share.status != "active" {
            return None;
        }
        let provider_id = share_provider(share)?;
        let stored = providers
            .providers
            .iter()
            .find(|s| s.app == AppKind::Codex && s.provider.id == provider_id)?;
        let account = authoritative_managed_account(stored, accounts)?;
        let binding = Binding::new(account, accounts)?;
        let policy = binding.policy(accounts, true);
        if policy.mode != ResetMode::InheritShare
            || !eligible_provider(stored, accounts, &binding.id)
        {
            return None;
        }
        Some(Self {
            binding,
            lead: share.banked_reset_expiry_lead_minutes,
            policy,
            provider_id: provider_id.into(),
            provider_revision: stored.resource.revision,
            runtime: providers
                .runtime_plan(stored.app, &stored.provider.id)?
                .runtime_fingerprint
                .clone(),
            app: stored.app,
            share: Some((id.into(), share.config_revision)),
        })
    }
}

#[derive(Default)]
struct History {
    blocked: bool,
    protected_until: i64,
    confirmed_at: Option<i64>,
    used: BTreeSet<String>,
    latest: Option<(i64, ResetCreditStatus)>,
}

impl History {
    fn read(binding: &Binding, ledger: &QuotaCycleLedger) -> Self {
        let mut result = Self {
            blocked: ledger.redeem_recovery_required,
            ..Self::default()
        };
        if let Some(source) = ledger.sources.get(&binding.source) {
            for op in ledger.operations.values().filter(|op| {
                op.source_ref == source.source_ref
                    && op.fence.identity_generation == binding.generation
            }) {
                result.used.insert(op.credit_fingerprint.clone());
                if !matches!(
                    op.status,
                    ResetCreditStatus::Confirmed | ResetCreditStatus::Rejected
                ) {
                    result.blocked = true;
                }
                if let Some(at) = op.confirmed_at_ms {
                    result.confirmed_at = result.confirmed_at.max(Some(at));
                    result.protected_until =
                        result.protected_until.max(at.saturating_add(PROTECTION_MS));
                }
                if result.latest.is_none_or(|(ms, _)| op.created_at_ms > ms) {
                    result.latest = Some((op.created_at_ms, op.status));
                }
            }
        }
        result
    }

    fn candidate(
        &self,
        binding: &Binding,
        snapshot: &Value,
        now: i64,
        lead: u32,
    ) -> Option<AutoResetCreditCandidate> {
        if self.blocked {
            return None;
        }
        credits::select_unspent_reset_credit(snapshot, &binding.workspace, now, lead, |id| {
            !self.used.contains(&binding.fingerprint(id))
        })
    }
}

impl ServerStateInner {
    pub(crate) async fn codex_reset_policy(&self, control: &ResetControl) -> anyhow::Result<Value> {
        anyhow::ensure!(control.provider.is_some(), "providerId is required");
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let binding = control.resolve(&providers, &accounts)?;
        let account = accounts
            .find_for_provider(ProviderType::CodexOAuth, Some(&binding.id))
            .context("Codex account missing")?;
        let enabled = providers
            .providers
            .iter()
            .any(|s| eligible_provider(s, &accounts, &binding.id));
        let shares = self.shares.read().await;
        let legacy = has_legacy_rule(&binding.id, &providers, &accounts, &shares);
        let policy = binding.policy(&accounts, legacy);
        let history = History::read(&binding, &shares.quota_cycle_ledger);
        let now = now_ms_i64();
        let probe = self
            .codex_reset_runtime
            .probe(&binding)
            .recover_pending(account, &history);
        let next = plan(&binding, &policy, account, &history, &probe, now);
        let scheduled = enabled && policy.mode == ResetMode::BeforeExpiry && !history.blocked;
        Ok(json!({
            "accountId":binding.id,"workspaceId":binding.workspace,"identity":binding.owner,
            "policyRevision":policy.revision,"mode":policy.mode,"leadMinutes":policy.lead_minutes,
            "providerEnabled":enabled,"legacyShareEnabled":legacy,"needsReconcile":history.blocked,
            "nextExecutionAtMs":scheduled.then_some(next.execute_at).flatten(),
            "nextCheckAtMs":scheduled.then_some(next.wake_at),"quotaRefreshPending":probe.quota_pending,
            "retrying":probe.failures > 0,
            "lastExecutionAtMs":history.latest.map(|(at,_)|at),"lastStatus":history.latest.map(|(_,s)|s)
        }))
    }

    pub(crate) async fn set_codex_reset_policy(
        &self,
        control: &ResetControl,
        change: ResetPolicyChange,
    ) -> anyhow::Result<Value> {
        anyhow::ensure!(
            control.provider.is_some() && (1..=10080).contains(&change.lead_minutes),
            "invalid Codex reset policy"
        );
        {
            let _references = self.reference_mutations.lock().await;
            let providers = self.providers_snapshot().await;
            let legacy = if change.mode == ResetMode::InheritShare {
                let accounts = self.accounts.read().await;
                let shares = self.shares.read().await;
                has_legacy_rule(&control.account_id, &providers, &accounts, &shares)
            } else {
                false
            };
            self.try_mutate_accounts_immediate_under_reference_guard(
                |accounts| -> anyhow::Result<()> {
                    let binding = control.resolve(&providers, accounts)?;
                    let current = binding.policy(accounts, legacy);
                    anyhow::ensure!(
                        binding.id == change.account_id
                            && binding.workspace == change.workspace_id
                            && binding.owner == change.identity
                            && current.revision == change.policy_revision,
                        "Codex reset policy or identity changed"
                    );
                    // The compatibility mode preserves historical consent only.
                    anyhow::ensure!(
                        change.mode != ResetMode::InheritShare
                            || current.mode == ResetMode::InheritShare,
                        "legacy Share authorization cannot be restored"
                    );
                    accounts.codex_reset_policies.insert(
                        binding.id,
                        ResetPolicy {
                            mode: change.mode,
                            lead_minutes: change.lead_minutes,
                            owner: binding.owner,
                            revision: current
                                .revision
                                .checked_add(1)
                                .context("policy revision overflow")?,
                        },
                    );
                    Ok(())
                },
            )
            .await??;
        }
        self.codex_reset_runtime.wake.notify_one();
        self.codex_reset_policy(control).await
    }
}

#[derive(Clone, Copy)]
enum Origin<'a> {
    Manual(&'a ResetControl),
    Auto(&'a Automatic),
}

struct Spend<'a> {
    binding: &'a Binding,
    origin: Origin<'a>,
    credit_id: &'a str,
    operation_id: &'a str,
    deadline: Option<i64>,
}

fn token(account: &Account) -> anyhow::Result<&str> {
    account
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Codex access token unavailable")
}

impl ServerStateInner {
    async fn reset_account(
        &self,
        binding: &Binding,
        origin: &Origin<'_>,
    ) -> anyhow::Result<Account> {
        anyhow::ensure!(
            !self.credential_persistence_degraded() && !self.is_shutting_down(),
            "Codex reset unavailable"
        );
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let account = accounts
            .find_for_provider(ProviderType::CodexOAuth, Some(&binding.id))
            .context("Codex account missing")?;
        anyhow::ensure!(
            Binding::new(account, &accounts).as_ref() == Some(binding),
            "Codex reset identity changed"
        );
        match origin {
            Origin::Manual(control) => {
                control.resolve(&providers, &accounts)?;
            }
            Origin::Auto(auth) => {
                let shares = self.shares.read().await;
                let current = if let Some((id, _)) = &auth.share {
                    Automatic::legacy(id, &providers, &accounts, &shares)
                } else {
                    Automatic::scheduled(binding.clone(), &providers, &accounts, &shares)
                };
                anyhow::ensure!(
                    current.as_ref() == Some(*auth),
                    "Codex reset authorization changed"
                );
            }
        }
        Ok(account.clone())
    }

    async fn reset_timeout(&self) -> Duration {
        Duration::from_millis(self.oauth_quota_refresh_timeout_ms().await.max(1000) as u64)
    }

    async fn read_reset_details(
        &self,
        account: &Account,
        workspace: &str,
    ) -> anyhow::Result<Result<credits::ParsedResetCreditDetails, ResetCreditDetailsError>> {
        let http = self.http_client().await;
        let timeout = self.reset_timeout().await;
        let token = token(account)?;
        #[cfg(test)]
        if let Some(url) = self.codex_reset_runtime.upstream.get() {
            return Ok(credits::fetch_reset_credit_details_from_url(
                &http,
                url,
                token,
                Some(workspace),
                timeout,
            )
            .await);
        }
        Ok(credits::fetch_reset_credit_details(&http, token, Some(workspace), timeout).await)
    }

    async fn live_reset_details(
        self: &Arc<Self>,
        auth: &Automatic,
        recover: bool,
    ) -> anyhow::Result<Value> {
        let b = &auth.binding;
        let origin = Origin::Auto(auth);
        let account = self.reset_account(b, &origin).await?;
        let mut details = self.read_reset_details(&account, &b.workspace).await?;
        if recover && matches!(details, Err(ResetCreditDetailsError::UpstreamHttp(401))) {
            self.recover_reset_token(b, &origin, account.token_refresh_generation)
                .await?;
            let fresh = self.reset_account(b, &origin).await?;
            details = self.read_reset_details(&fresh, &b.workspace).await?;
        }
        let details = details.map_err(|e| anyhow::anyhow!("Codex reset details: {}", e.code()))?;
        let snapshot = credits::merge_reset_credit_snapshot(
            None,
            Ok(details),
            None,
            Some(&b.workspace),
            now_ms_i64(),
        );
        anyhow::ensure!(
            snapshot["detailsAvailable"] == true && snapshot["detailsStale"] == false,
            "incomplete Codex reset details"
        );
        self.reset_account(b, &origin).await?;
        self.codex_reset_runtime.remember(b, &snapshot);
        Ok(snapshot)
    }

    async fn recover_reset_token(
        self: &Arc<Self>,
        binding: &Binding,
        origin: &Origin<'_>,
        token_generation: u64,
    ) -> anyhow::Result<()> {
        self.reset_account(binding, origin).await?;
        self.refresh_managed_account_inner(
            ProviderType::CodexOAuth,
            &binding.id,
            Some(binding.generation),
            true,
            ManagedAccountRefreshAccess::RejectedCredential {
                incarnation: binding.incarnation,
                token_generation,
                grok_bearer: None,
            },
        )
        .await
        .map_err(|_| anyhow::anyhow!("Codex OAuth recovery failed"))
    }

    async fn ensure_reset_token(
        self: &Arc<Self>,
        binding: &Binding,
        origin: &Origin<'_>,
    ) -> anyhow::Result<()> {
        self.reset_account(binding, origin).await?;
        self.refresh_managed_account_inner(
            ProviderType::CodexOAuth,
            &binding.id,
            Some(binding.generation),
            false,
            ManagedAccountRefreshAccess::BoundIncarnation(binding.incarnation),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Codex token refresh failed"))
    }

    async fn send_credit(
        &self,
        spend: &Spend<'_>,
        request_id: &str,
    ) -> anyhow::Result<(
        u64,
        Result<ConsumeResetCreditResult, BankedResetActionError>,
    )> {
        let http = self.http_client().await;
        let timeout = self.reset_timeout().await;
        let account = self.reset_account(spend.binding, &spend.origin).await?;
        let token = token(&account)?;
        if let Origin::Auto(auth) = spend.origin {
            // The durable intent may have waited on storage. Refuse an aged
            // check or a newer quota sample that no longer shows this voucher.
            let now = now_ms_i64();
            let live = self
                .codex_reset_runtime
                .probe(spend.binding)
                .snapshot(&account, now);
            let current = credits::select_unspent_reset_credit(
                &live,
                &spend.binding.workspace,
                now,
                auth.lead,
                |id| id == spend.credit_id,
            );
            anyhow::ensure!(
                live["detailsSource"] == "details"
                    && live["detailsFetchedAt"]
                        .as_i64()
                        .is_some_and(|at| (now - 15_000..=now).contains(&at))
                    && current.is_some_and(|c| Some(c.expires_at_ms) == spend.deadline),
                "Codex reset credit changed or outside execution window"
            );
        }
        let workspace = Some(spend.binding.workspace.as_str());
        #[cfg(test)]
        if let Some(url) = self.codex_reset_runtime.upstream.get() {
            return Ok((
                account.token_refresh_generation,
                credits::consume_reset_credit_from_url(
                    &http,
                    url,
                    token,
                    workspace,
                    spend.credit_id,
                    request_id,
                    timeout,
                )
                .await,
            ));
        }
        Ok((
            account.token_refresh_generation,
            credits::consume_reset_credit_with_request_id(
                &http,
                token,
                workspace,
                spend.credit_id,
                request_id,
                timeout,
            )
            .await,
        ))
    }

    async fn retry_credit(
        self: &Arc<Self>,
        spend: &Spend<'_>,
        request_id: &str,
        token_generation: u64,
    ) -> anyhow::Result<ConsumeResetCreditResult> {
        self.recover_reset_token(spend.binding, &spend.origin, token_generation)
            .await?;
        let mut retry_deadline = spend.deadline;
        if let Origin::Auto(auth) = spend.origin {
            let live = self.live_reset_details(auth, false).await?;
            let candidate = credits::select_unspent_reset_credit(
                &live,
                &spend.binding.workspace,
                now_ms_i64(),
                auth.lead,
                |id| id == spend.credit_id,
            )
            .context("Codex credit no longer available after OAuth recovery")?;
            retry_deadline = Some(candidate.expires_at_ms);
        }
        let retry = Spend {
            deadline: retry_deadline,
            ..*spend
        };
        self.send_credit(&retry, request_id)
            .await?
            .1
            .map_err(|_| anyhow::anyhow!("Codex reset retry did not return a receipt"))
    }

    // Both account locks are held by the caller. No post-dispatch error may
    // bypass finish: even a failed 401 recovery has a durable terminal outcome.
    async fn execute_credit(
        self: &Arc<Self>,
        spend: Spend<'_>,
    ) -> anyhow::Result<(PreparedResetCredit, bool)> {
        let b = spend.binding;
        let account = self.reset_account(b, &spend.origin).await?;
        token(&account)?;
        let prepared = self
            .prepare_codex_reset_credit(
                &account,
                b.incarnation,
                spend.credit_id,
                spend.operation_id,
            )
            .await?;
        if !prepared.dispatch {
            return Ok((prepared, true));
        }
        let result = match self.send_credit(&spend, &prepared.request_id).await {
            Ok((_, Ok(receipt))) => Some(receipt),
            Ok((generation, Err(BankedResetActionError::UpstreamHttp(401, _)))) => self
                .retry_credit(&spend, &prepared.request_id, generation)
                .await
                .ok(),
            Ok((_, Err(_))) => None,
            Err(error) => {
                // No network send occurred. Remove only this caller's unsent intent.
                self.cancel_unsent_credit(&prepared).await?;
                return Err(error);
            }
        };
        let outcome = self
            .finish_codex_reset_credit(&prepared.operation_id, result.as_ref(), &b.id)
            .await?;
        tracing::info!(operation_id = %outcome.operation_id, status = ?outcome.status, automatic = matches!(spend.origin, Origin::Auto(_)), "Codex banked reset recorded");
        self.codex_reset_runtime.wake.notify_one();
        if matches!(
            outcome.status,
            ResetCreditStatus::Confirmed | ResetCreditStatus::Rejected
        ) {
            self.refresh_after_credit(b).await;
        }
        Ok((outcome, false))
    }

    async fn refresh_after_credit(self: &Arc<Self>, b: &Binding) {
        let valid = {
            let accounts = self.accounts.read().await;
            accounts
                .find_for_provider(ProviderType::CodexOAuth, Some(&b.id))
                .and_then(|a| Binding::new(a, &accounts))
                .as_ref()
                == Some(b)
        };
        if valid {
            let failed = self
                .refresh_bound_codex_quota(&b.id, b.generation, true, Some(b.incarnation))
                .await
                .is_err();
            self.codex_reset_runtime.record_refresh(b, failed);
        }
    }

    pub(crate) async fn consume_manual_credit(
        self: &Arc<Self>,
        control: ResetControl,
        credit_id: &str,
        operation_id: &str,
    ) -> anyhow::Result<Value> {
        let _process = self.lock_codex_banked_reset(&control.account_id).await;
        let _file = self
            .acquire_codex_banked_reset_file_lock(&control.account_id)
            .await?;
        let b = {
            let providers = self.providers.read().await;
            let accounts = self.accounts.read().await;
            control.resolve(&providers, &accounts)?
        };
        let origin = Origin::Manual(&control);
        let account = self.reset_account(&b, &origin).await?;
        let (outcome, replayed) = if let Some(previous) = self
            .replay_codex_reset_credit(&account, b.incarnation, credit_id, operation_id)
            .await?
        {
            (previous, true)
        } else {
            self.ensure_reset_token(&b, &origin).await?;
            self.execute_credit(Spend {
                binding: &b,
                origin,
                credit_id,
                operation_id,
                deadline: None,
            })
            .await?
        };
        let mut response = outcome.response(replayed);
        if outcome.status == ResetCreditStatus::Confirmed {
            response["quotaRefreshPending"] = json!(
                self.codex_reset_runtime.probe(&b).quota_pending
                    || self.redemption_window_pending(&outcome.operation_id).await
            );
        }
        Ok(response)
    }

    pub(crate) async fn maybe_auto_consume_banked_reset_for_share(
        self: &Arc<Self>,
        share_id: &str,
    ) -> anyhow::Result<bool> {
        // Keep the common path local and avoid the file lock on every turn.
        if self
            .shares
            .read()
            .await
            .get(share_id)
            .and_then(share_provider)
            .is_none()
        {
            return Ok(false);
        }
        let auth = {
            let providers = self.providers.read().await;
            let accounts = self.accounts.read().await;
            let shares = self.shares.read().await;
            let Some(auth) = Automatic::legacy(share_id, &providers, &accounts, &shares) else {
                return Ok(false);
            };
            let Some(account) =
                accounts.find_for_provider(ProviderType::CodexOAuth, Some(&auth.binding.id))
            else {
                return Ok(false);
            };
            let history = History::read(&auth.binding, &shares.quota_cycle_ledger);
            let probe = self
                .codex_reset_runtime
                .probe(&auth.binding)
                .recover_pending(account, &history);
            let now = now_ms_i64();
            if history.blocked
                || probe.retry_at > now
                || (!probe.quota_pending
                    && (history.protected_until > now
                        || history
                            .candidate(&auth.binding, &probe.snapshot(account, now), now, auth.lead)
                            .is_none()))
            {
                return Ok(false);
            }
            auth
        };
        let result = self.run_reset_check(&auth).await;
        if result.is_err() {
            self.codex_reset_runtime.defer(&auth.binding, true);
        }
        result
    }

    async fn run_reset_check(self: &Arc<Self>, auth: &Automatic) -> anyhow::Result<bool> {
        let b = &auth.binding;
        let _process = self.lock_codex_banked_reset(&b.id).await;
        let _file = self.acquire_codex_banked_reset_file_lock(&b.id).await?;
        let origin = Origin::Auto(auth);
        let account = self.reset_account(b, &origin).await?;
        let history = History::read(b, &self.shares.read().await.quota_cycle_ledger);
        let now = now_ms_i64();
        if history.blocked {
            return Ok(false);
        }
        let probe = self
            .codex_reset_runtime
            .probe(b)
            .recover_pending(&account, &history);
        if probe.quota_pending {
            if probe.retry_at <= now {
                self.refresh_after_credit(b).await;
            }
            return Ok(false);
        }
        if history.protected_until > now || probe.retry_at > now {
            return Ok(false);
        }
        if auth.share.is_some() {
            let hint = probe.snapshot(&account, now);
            if history.candidate(b, &hint, now, auth.lead).is_none() {
                return Ok(false);
            }
        } else if plan(b, &auth.policy, &account, &history, &probe, now).wake_at > now {
            return Ok(false);
        }
        self.ensure_reset_token(b, &origin).await?;
        let live = self.live_reset_details(auth, true).await?;
        let history = History::read(b, &self.shares.read().await.quota_cycle_ledger);
        let now = now_ms_i64();
        let Some(candidate) = history.candidate(b, &live, now, auth.lead) else {
            return Ok(false);
        };
        if history.protected_until > now {
            return Ok(false);
        }
        let operation_id = credits::stable_auto_reset_redeem_request_id(
            &b.owner,
            "expiry",
            &b.workspace,
            &candidate.credit_id,
        );
        let (outcome, replayed) = self
            .execute_credit(Spend {
                binding: b,
                origin,
                credit_id: &candidate.credit_id,
                operation_id: &operation_id,
                deadline: Some(candidate.expires_at_ms),
            })
            .await?;
        Ok(!replayed && outcome.status == ResetCreditStatus::Confirmed)
    }
}
