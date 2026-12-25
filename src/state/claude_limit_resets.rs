//! Claude limit resets are irreversible, manual admin operations. A cached
//! entitlement can be displayed but can never authorize a spend.
use super::*;
use crate::clients::oauth::claude_limit_resets::{Client, Receipt};
use crate::domain::accounts::{
    claude_limit_resets::{self as resets, Operation, Status},
    store::claude_account_uuid,
};
use crate::domain::providers::runtime::authoritative_managed_account;
use crate::domain::sharing::{
    quota_cycle::QuotaTimeBasis, quota_cycle_source::managed_quota_source_identity,
    subscription_identity::SubscriptionIdentityKey,
};
use serde_json::json;
use uuid::Uuid;

type ResultOf<T> = Result<T, &'static str>;
const CLAUDE: ProviderType = ProviderType::ClaudeOAuth;
const CHANGED: &str = "claude_reset_target_changed";
const STORAGE: &str = "claude_reset_persistence_failed";
const CHECK: &str = "claude_reset_refresh_required";
const UNKNOWN: &str = "claude_reset_outcome_unknown";

#[derive(Default, Debug)]
pub(super) struct Runtime {
    locks: AccountRefreshLocks,
    confirmations: Mutex<BTreeMap<Uuid, Confirmation>>,
    #[cfg(test)]
    upstream: std::sync::OnceLock<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ClaudeResetCommand {
    provider_id: String,
    expected_revision: u64,
    account_id: String,
    auth_identity_generation: u64,
    operation_id: Option<String>,
    confirmation_token: Option<String>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    prepare: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Binding {
    owner: String,
    incarnation: u64,
    source: Option<String>,
    generation: u64,
}

#[derive(Debug, PartialEq, Eq)]
struct Confirmation {
    target: String,
    organization: String,
    grant: String,
    proof: String,
    until: i64,
}

fn digest(value: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(value))
}

fn reset_owner(store: &AccountStore, a: &Account) -> Option<String> {
    let owner = store.claude_thread_owner_id(&a.id)?;
    Some(digest(format!(
        "claude-limit-reset:v1\0{}\0{}\0{owner}",
        a.id, a.auth_identity_generation
    )))
}

// This opaque tag is scoped to a Share, provider and credential incarnation.
// Neither it nor any reset journal data belongs in public headers or Share views.
fn binding_tag(share: &str, provider: &str, owner: &str) -> String {
    digest(format!("claude-limit:v1\0{share}\0{provider}\0{owner}"))
}

#[derive(Clone)]
pub(crate) struct ClaudeLimitSignal(pub String);

impl ClaudeLimitSignal {
    pub const HEADER: &'static str = "x-tokenswitch-internal-claude-limit";
}

fn bound_claude<'a>(
    share: &Share,
    providers: &ProviderStore,
    accounts: &'a AccountStore,
) -> Option<(&'a Account, String)> {
    let provider = crate::domain::sharing::shares::callable_bindings(share, providers)
        .remove(&AppKind::Claude)?;
    let stored = providers.providers.iter().find(|p| {
        p.app == AppKind::Claude && p.provider.id == provider && p.provider_type == CLAUDE
    })?;
    Some((authoritative_managed_account(stored, accounts)?, provider))
}

impl ServerStateInner {
    // A local refusal for an already-limited account must carry the same
    // evidence as the original upstream 429, including the original timestamp.
    pub(crate) async fn claude_shared_limit_signal(
        &self,
        share: &str,
        expected: Option<(&str, &str, u64)>,
    ) -> Option<ClaudeLimitSignal> {
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        let (a, provider) = bound_claude(shares.get(share)?, &providers, &accounts)?;
        if expected.is_some_and(|(p, id, g)| {
            p != provider || id != a.id || g != a.auth_identity_generation
        }) {
            return None;
        }
        let marker = accounts.claude_shared_limits.get(&a.id)?;
        if marker.generation != a.auth_identity_generation
            || a.rate_limited_until != Some(marker.until)
            || marker.until <= now_ms_i64()
        {
            return None;
        }
        let windows = match (marker.five_hour, marker.seven_day) {
            (true, false) => "5h",
            (false, true) => "7d",
            (true, true) => "both",
            _ => return None,
        };
        let tag = binding_tag(share, &provider, &reset_owner(&accounts, a)?);
        Some(ClaudeLimitSignal(format!(
            "{windows}:{}:{tag}",
            marker.observed
        )))
    }

    pub(super) async fn has_new_claude_recovery(&self, before: &Account, after: &Account) -> bool {
        let accounts = self.accounts.read().await;
        let Some(owner) = reset_owner(&accounts, after) else {
            return false;
        };
        self.shares
            .read()
            .await
            .claude_reset_operations
            .values()
            .any(|op| {
                op.owner == owner
                    && op.outcome == "reset"
                    && op.finished_at_ms.is_some_and(|end| {
                        before.quota_refreshed_at.unwrap_or_default() <= end
                            && after.quota_refreshed_at.is_some_and(|at| at > end)
                    })
            })
    }
}

pub(super) fn recovery_for_share(
    share: &Share,
    providers: &ProviderStore,
    accounts: &AccountStore,
    journal: &ShareStore,
    now: i64,
) -> Option<crate::domain::sharing::router_contract::ClaudeLimitRecovery> {
    let (a, provider_id) = bound_claude(share, providers, accounts)?;
    let owner = reset_owner(accounts, a)?;
    let quota = a.quota.as_ref()?;
    let queried_at_ms = a.quota_refreshed_at?;
    if a.needs_relogin
        || a.last_refresh_error.is_some()
        || a.rate_limited_until.is_some_and(|at| at > now)
        || !quota.success
        || queried_at_ms > now
        || journal.quota_cycle_ledger.redeem_recovery_required
        || quota.tiers.iter().any(|t| {
            matches!(t.name.as_str(), "five_hour" | "seven_day")
                && t.utilization.is_some_and(|p| !(0.0..1.0).contains(&p))
        })
    {
        return None;
    }
    let op = journal
        .claude_reset_operations
        .values()
        .filter(|op| op.owner == owner && op.outcome == "reset")
        .max_by_key(|op| op.created_at_ms)?;
    let finished = op.finished_at_ms?;
    if op.created_at_ms <= 0
        || finished < op.created_at_ms
        || queried_at_ms <= finished
        || now.saturating_sub(op.created_at_ms) > 1_800_000
    {
        return None;
    }
    let restored =
        |name: &str| op.cleared.iter().any(|w| w == name) && resets::available(quota, name);
    let five_hour = restored("five_hour");
    let seven_day = restored("seven_day");
    (five_hour || seven_day).then(
        || crate::domain::sharing::router_contract::ClaudeLimitRecovery {
            binding: binding_tag(&share.id, &provider_id, &owner),
            provider_id,
            // Compare to claim start, never a later refresh: replay cannot
            // shorten a new cooldown observed after the reset.
            reset_at_ms: op.created_at_ms,
            queried_at_ms,
            five_hour,
            seven_day,
        },
    )
}

fn cycle_enabled() -> bool {
    std::env::var("TOKENSWITCH_CLAUDE_WEEKLY_RESET_CYCLE").as_deref() == Ok("1")
}

impl ClaudeResetCommand {
    fn binding(&self, store: &AccountStore) -> ResultOf<(Binding, Account)> {
        let a = store
            .find_for_provider(CLAUDE, Some(&self.account_id))
            .ok_or(CHANGED)?;
        if a.auth_identity_generation != self.auth_identity_generation {
            return Err(CHANGED);
        }
        let owner = reset_owner(store, a).ok_or(CHANGED)?;
        let source = claude_account_uuid(a).map(|account_uuid| {
            let principal = SubscriptionIdentityKey::ClaudeOAuth { account_uuid }.fingerprint();
            managed_quota_source_identity(a, store, &principal, "shared_weekly")
        });
        Ok((
            Binding {
                owner,
                incarnation: store.account_incarnation(&a.id).ok_or(CHANGED)?,
                source,
                generation: a.auth_identity_generation,
            },
            a.clone(),
        ))
    }
    async fn resolve(&self, state: &ServerStateInner) -> ResultOf<(Binding, Account)> {
        let providers = state.providers.read().await;
        let accounts = state.accounts.read().await;
        let mut revision = None;
        for stored in &providers.providers {
            if stored.provider.id != self.provider_id
                && crate::domain::providers::bundle::bundle_id(&stored.provider)
                    != Some(self.provider_id.as_str())
            {
                continue;
            }
            if stored.provider_type != CLAUDE
                || authoritative_managed_account(stored, &accounts)
                    .is_none_or(|a| a.id != self.account_id)
            {
                return Err(CHANGED);
            }
            revision = revision.max(Some(stored.resource.revision));
        }
        if revision != Some(self.expected_revision) {
            return Err(CHANGED);
        }
        self.binding(&accounts)
    }
    fn check_account(&self, a: &Account) -> ResultOf<()> {
        if a.needs_relogin || !resets::supported(a) {
            return Err("claude_reset_unsupported");
        }
        Ok(())
    }
    fn target(&self, b: &Binding) -> String {
        digest(format!(
            "{}\0{}\0{}\0{}",
            b.owner, b.incarnation, self.provider_id, self.expected_revision
        ))
    }
    fn operation(&self) -> ResultOf<String> {
        self.operation_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .filter(|id| !id.is_nil())
            .map(|id| id.to_string())
            .ok_or("claude_reset_operation_required")
    }
}

fn check_identity(a: &Account, org: Uuid, principal: Option<Uuid>) -> ResultOf<()> {
    if let Some(id) = claude_account_uuid(a) {
        if principal.is_none() || Uuid::parse_str(&id).ok() != principal {
            return Err(CHANGED);
        }
    }
    if let Some(profile) = a.profile.as_ref() {
        for path in [
            "/organizationUUID",
            "/organization_uuid",
            "/organization/uuid",
        ] {
            if let Some(id) = profile
                .pointer(path)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if Uuid::parse_str(id) != Ok(org) {
                    return Err(CHANGED);
                }
            }
        }
    }
    Ok(())
}

fn confirmation(
    target: String,
    org: Uuid,
    principal: Option<Uuid>,
    live: &resets::Live,
    now: i64,
) -> Option<Confirmation> {
    let credit = live.status.ready()?;
    let id = live.next_id.as_ref()?;
    let organization = digest(format!("claude-org:{org}"));
    let grant = digest(
        json!([
            organization,
            id,
            credit.starts_at_ms,
            credit.expires_at_ms,
            credit.resets_left
        ])
        .to_string(),
    );
    // Usage percentages may change while the administrator reads the dialog.
    let proof = digest(
        json!([
            grant,
            principal.map(|id| id.to_string()),
            credit.kind,
            credit.clears,
            credit.use_requires_limit,
            credit.resets_total,
            live.status.weekly_resets_at_ms
        ])
        .to_string(),
    );
    let until = credit.expires_at_ms.unwrap_or(i64::MAX).min(now + 120_000);
    (until > now).then_some(Confirmation {
        target,
        organization,
        grant,
        proof,
        until,
    })
}

fn blocked(shares: &ShareStore, c: &Confirmation, now: i64) -> bool {
    shares.quota_cycle_ledger.redeem_recovery_required
        || shares.claude_reset_operations.values().any(|op| {
            let same_grant = op.outcome == "reset"
                && op.grant == c.grant
                && op
                    .expires_at_ms
                    .unwrap_or(op.created_at_ms.saturating_add(86_400_000))
                    > now;
            op.organization == c.organization
                && (op.blocks(now) || op.cooldown_until_ms.is_some_and(|t| t > now) || same_grant)
        })
}

fn persist_receipt(
    shares: &mut ShareStore,
    usage: &UsageStore,
    b: &Binding,
    id: &str,
    receipt: Receipt,
    received: i64,
    verified: bool,
) -> ResultOf<Value> {
    let op = shares
        .claude_reset_operations
        .get(id)
        .filter(|o| o.owner == b.owner)
        .ok_or(UNKNOWN)?;
    if op.outcome != "dispatched" {
        return Ok(op.public());
    }
    let mut advanced = false;
    if verified
        && receipt.outcome == "reset"
        && receipt.cleared.iter().any(|window| window == "seven_day")
        && received >= op.created_at_ms
        && !shares.quota_cycle_ledger.redeem_recovery_required
    {
        if let Some(source) = b
            .source
            .as_ref()
            .and_then(|s| shares.quota_cycle_ledger.sources.get(s))
            .filter(|s| {
                s.bucket_id == "shared_weekly"
                    && s.fence.account_incarnation == b.incarnation
                    && s.fence.identity_generation == b.generation
                    && s.cycle.as_ref().is_some_and(|cycle| {
                        cycle.starts_at_ms < op.created_at_ms
                            && cycle.ends_at_ms.is_some_and(|end| received < end)
                    })
            })
        {
            let source_ref = source.source_ref.clone();
            let fence = source.fence.clone();
            let ids: Vec<_> = shares
                .quota_cycle_sources
                .iter()
                .filter(|(_, s)| **s == source_ref)
                .map(|(id, _)| id.clone())
                .collect();
            if !ids.is_empty() {
                // Claude preserves the natural weekly deadline. Avoid the Codex
                // apply_redemption path which deliberately discards that deadline.
                advanced = shares
                    .quota_cycle_ledger
                    .apply_reset(
                        &source_ref,
                        &fence,
                        &format!("claude:{id}"),
                        received,
                        received,
                        QuotaTimeBasis::RedeemConfirmation,
                    )
                    .map_err(|_| UNKNOWN)?;
                for id in ids {
                    shares
                        .project_account_reset(&id, &source_ref, usage, received)
                        .map_err(|_| UNKNOWN)?;
                }
            }
        }
    }
    let op = shares.claude_reset_operations.get_mut(id).ok_or(UNKNOWN)?;
    op.outcome = receipt.outcome;
    op.cleared = receipt.cleared;
    op.cooldown_until_ms = receipt.cooldown_until_ms;
    op.finished_at_ms = Some(received);
    op.cycle_advanced = advanced;
    Ok(op.public())
}

impl ServerStateInner {
    pub(crate) async fn claude_reset(
        self: &Arc<Self>,
        cmd: &str,
        args: ClaudeResetCommand,
    ) -> ResultOf<Value> {
        let (b, _) = args.resolve(self).await?;
        if cmd == "list_claude_limit_reset_operations" {
            let shares = self.shares.read().await;
            let mut history: Vec<_> = shares
                .claude_reset_operations
                .values()
                .filter(|op| op.owner == b.owner)
                .collect();
            history.sort_by_key(|op| std::cmp::Reverse(op.created_at_ms));
            return Ok(
                json!({"operations":history.into_iter().take(20).map(Operation::public).collect::<Vec<_>>() }),
            );
        }
        if cmd == "get_claude_limit_reset_operation"
            || cmd == "recheck_claude_limit_reset_operation"
        {
            let op = self
                .claude_receipt(&args.operation()?, &b)
                .await?
                .ok_or("claude_reset_operation_missing")?;
            if cmd == "get_claude_limit_reset_operation" {
                return Ok(op);
            }
            let mut read_only = args;
            read_only.prepare = false;
            let current = self
                .clone()
                .run_claude_reset(read_only, b, false, true)
                .await?;
            return Ok(json!({"operation":op,"current":current}));
        }
        if cmd == "claude_limit_reset_consume" {
            let state = self.clone();
            // Keep the intent and receipt together even if the browser disconnects.
            return tokio::spawn(state.run_claude_reset(args, b, true, true))
                .await
                .map_err(|_| UNKNOWN)?;
        }
        if cmd != "claude_limit_reset_status" {
            return Err(CHECK);
        }
        let force = args.force;
        self.clone().run_claude_reset(args, b, false, force).await
    }

    async fn claude_receipt(&self, id: &str, b: &Binding) -> ResultOf<Option<Value>> {
        let shares = self.shares.read().await;
        match shares.claude_reset_operations.get(id) {
            Some(op) if op.owner != b.owner => Err(CHANGED),
            Some(op) => Ok(Some(op.public())),
            None => Ok(None),
        }
    }

    async fn cache_claude_status(
        self: &Arc<Self>,
        args: &ClaudeResetCommand,
        b: &Binding,
        a: &Account,
        status: &Status,
    ) -> ResultOf<()> {
        let (before, after) = self
            .try_mutate_accounts_immediate(|accounts| {
                let (current, before) = args.binding(accounts)?;
                if current != *b
                    || before.token_refresh_generation != a.token_refresh_generation
                    || before.access_token != a.access_token
                {
                    return Err(CHANGED);
                }
                let account = accounts
                    .accounts
                    .iter_mut()
                    .find(|v| v.id == args.account_id)
                    .ok_or(CHANGED)?;
                resets::attach(account.quota.get_or_insert_with(Default::default), status);
                Ok((before, account.clone()))
            })
            .await
            .map_err(|_| STORAGE)??;
        let _ = self
            .refresh_account_runtime_metadata_if_changed(&before, &after)
            .await;
        self.emit_oauth_quota_updated_event(&after, true);
        Ok(())
    }

    async fn run_claude_reset(
        self: Arc<Self>,
        args: ClaudeResetCommand,
        b: Binding,
        consume: bool,
        force: bool,
    ) -> ResultOf<Value> {
        let _single = self
            .claude_resets
            .locks
            .lock(CLAUDE, &args.account_id)
            .await;
        let (current, a) = args.resolve(&self).await?;
        if current != b {
            return Err(CHANGED);
        }
        if consume {
            if let Some(result) = self.claude_receipt(&args.operation()?, &b).await? {
                return Ok(result);
            }
        }
        args.check_account(&a)?;
        let now = now_ms_i64();
        let prior = resets::cached(&a);
        if !force
            || prior
                .as_ref()
                .is_some_and(|s| s.retry_at_ms.is_some_and(|t| t > now))
        {
            if consume {
                return Err(CHECK);
            }
            return Ok(
                json!({"status":prior.map(|s|s.public(now)),"cycleEnabled":cycle_enabled()}),
            );
        }
        let expected = if consume {
            let token = args
                .confirmation_token
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or(CHECK)?;
            let c = self
                .claude_resets
                .confirmations
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&token)
                .ok_or(CHECK)?;
            if c.until <= now || c.target != args.target(&b) {
                return Err(CHECK);
            }
            Some(c)
        } else {
            None
        };
        if self.credential_persistence_degraded() {
            return Err(STORAGE);
        }
        self.refresh_managed_account_inner(
            CLAUDE,
            &args.account_id,
            Some(b.generation),
            false,
            ManagedAccountRefreshAccess::BoundIncarnation(b.incarnation),
        )
        .await
        .map_err(|_| "claude_reset_auth_required")?;
        let refresh = self
            .account_refresh_locks
            .lock(CLAUDE, &args.account_id)
            .await;
        let (current, a) = args.resolve(&self).await?;
        if current != b {
            return Err(CHANGED);
        }
        args.check_account(&a)?;
        let token = a
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or("claude_reset_auth_required")?;
        let client = Client::new(Duration::from_secs(12)).map_err(|_| CHECK)?;
        #[cfg(test)]
        let client = if let Some(origin) = self.claude_resets.upstream.get() {
            client.with_origin(origin)
        } else {
            client
        };
        // A second local binding of the same organization must not race the
        // final live read. Acquire this lock before the spend preflight.
        let _org_lock = if let Some(c) = &expected {
            Some(
                self.acquire_codex_banked_reset_file_lock(&format!(
                    "claude-org:{}",
                    c.organization
                ))
                .await
                .map_err(|_| STORAGE)?,
            )
        } else {
            None
        };
        let live = match client.query(token).await {
            Ok(current) => current,
            Err(e) => {
                self.cache_claude_status(&args, &b, &a, &e.stale(resets::cached(&a), now_ms_i64()))
                    .await?;
                return Err(CHECK);
            }
        };
        let now = now_ms_i64();
        let Some(credit) = live.status.ready() else {
            self.cache_claude_status(&args, &b, &a, &live.status)
                .await?;
            if consume {
                return Err(CHECK);
            }
            return Ok(json!({"status":live.status.public(now),"cycleEnabled":cycle_enabled()}));
        };
        let (org, principal) = match client.profile(token).await {
            Ok(result) => result,
            Err(e) => {
                self.cache_claude_status(&args, &b, &a, &e.stale(Some(live.status), now_ms_i64()))
                    .await?;
                return Err("claude_reset_identity_unverified");
            }
        };
        check_identity(&a, org, principal)?;
        let now = now_ms_i64();
        let c = confirmation(args.target(&b), org, principal, &live, now).ok_or(CHECK)?;
        let (current, latest) = args.resolve(&self).await?;
        if current != b
            || latest.token_refresh_generation != a.token_refresh_generation
            || latest.access_token != a.access_token
        {
            return Err(CHANGED);
        }
        args.check_account(&latest)?;
        check_identity(&latest, org, principal)?;
        if !consume {
            let mut status = live.status;
            let denied = {
                let shares = self.shares.read().await;
                status.hold_until_ms = shares
                    .claude_reset_operations
                    .values()
                    .filter(|op| op.organization == c.organization && op.blocks(now))
                    .map(|op| op.created_at_ms.saturating_add(86_400_000))
                    .max();
                blocked(&shares, &c, now)
            };
            if denied {
                status.stale = true;
            }
            self.cache_claude_status(&args, &b, &a, &status).await?;
            let confirmation_token = if denied || !args.prepare || args.operation_id.is_some() {
                None
            } else {
                let mut map = self
                    .claude_resets
                    .confirmations
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                map.retain(|_, v| v.until > now);
                if map.len() >= 1024 {
                    return Err(CHECK);
                }
                let id = Uuid::new_v4();
                map.insert(id, c);
                Some(id.to_string())
            };
            return Ok(
                json!({"status":status.public(now),"confirmationToken":confirmation_token,"blocked":denied,"cycleEnabled":cycle_enabled()}),
            );
        }

        let expected = expected.ok_or(CHECK)?;
        if expected.organization != c.organization
            || expected.proof != c.proof
            || expected.until <= now
        {
            return Err(CHECK);
        }
        let grant = live.next_id.as_deref().ok_or(CHECK)?;
        let id = args.operation()?;
        let request = Uuid::new_v4();
        let mut pending = live.status.clone();
        pending.stale = true;
        pending.hold_until_ms = Some(now + 86_400_000);
        self.cache_claude_status(&args, &b, &a, &pending).await?;
        let operation = Operation {
            id: id.clone(),
            owner: b.owner.clone(),
            organization: c.organization.clone(),
            grant: c.grant.clone(),
            request_id: request.to_string(),
            created_at_ms: now,
            expires_at_ms: credit.expires_at_ms,
            outcome: "dispatched".into(),
            cleared: Vec::new(),
            cooldown_until_ms: None,
            finished_at_ms: None,
            cycle_advanced: false,
        };
        {
            let _workspace = self.codex_workspace_rebind_transactions.lock().await;
            self.recover_pending_codex_workspace_rebind_transaction("Claude limit reset")
                .map_err(|_| STORAGE)?;
            self.verify_reset_restore_fence()
                .await
                .map_err(|_| STORAGE)?;
            self.try_mutate_shares_in_workspace_transaction(|shares| {
                if blocked(shares, &c, now_ms_i64())
                    || shares.claude_reset_operations.contains_key(&id)
                {
                    return Err(CHECK);
                }
                shares.claude_reset_operations.insert(id.clone(), operation);
                Ok(())
            })
            .await
            .map_err(|_| STORAGE)??;
        }
        let valid = args.resolve(&self).await.is_ok_and(|(target, latest)| {
            target == b
                && args.check_account(&latest).is_ok()
                && check_identity(&latest, org, principal).is_ok()
                && latest.access_token == a.access_token
                && latest.token_refresh_generation == a.token_refresh_generation
        }) && now_ms_i64() < expected.until
            && !self.credential_persistence_degraded();
        let receipt = if valid {
            client.claim(token, org, grant, request).await
        } else {
            Receipt {
                outcome: "cancelled".into(),
                ..Receipt::unknown()
            }
        };
        let received = now_ms_i64();
        let weekly = cycle_enabled()
            && principal.is_some()
            && receipt.outcome == "reset"
            && receipt.cleared.iter().any(|w| w == "seven_day")
            && credit.clears.iter().any(|w| w == "seven_day")
            && receipt.cleared.iter().all(|w| credit.clears.contains(w));
        let success = receipt.outcome == "reset";
        let cooldown = receipt.cooldown_until_ms.filter(|t| *t > received);
        let result = self
            .finish_claude_reset(&args, &b, &id, receipt, received, weekly)
            .await?;
        if result["outcome"] != "unknown" {
            pending.hold_until_ms = None;
            pending.cooldown_until_ms = cooldown;
            // A successful claim invalidates the preflight balance. Do not
            // synthesize the new balance if the follow-up quota read fails.
            if success {
                pending.grants.clear();
            }
            let _ = self.cache_claude_status(&args, &b, &a, &pending).await;
        }
        drop(refresh);
        drop(_org_lock);
        #[cfg(test)]
        if self.claude_resets.upstream.get().is_some() {
            return Ok(result);
        }
        if success
            && args
                .resolve(&self)
                .await
                .is_ok_and(|(target, _)| target == b)
        {
            let _ = self
                .refresh_bound_account_quota_for_generation(
                    CLAUDE,
                    &args.account_id,
                    b.generation,
                    true,
                )
                .await;
        }
        Ok(result)
    }

    async fn finish_claude_reset(
        self: &Arc<Self>,
        args: &ClaudeResetCommand,
        b: &Binding,
        id: &str,
        receipt: Receipt,
        received: i64,
        weekly: bool,
    ) -> ResultOf<Value> {
        let _workspace = self.codex_workspace_rebind_transactions.lock().await;
        self.recover_pending_codex_workspace_rebind_transaction("Claude reset receipt")
            .map_err(|_| UNKNOWN)?;
        self.verify_reset_restore_fence()
            .await
            .map_err(|_| UNKNOWN)?;
        let _quota = self.share_quota_mutations.lock().await;
        let verified = weekly
            && args
                .resolve(self)
                .await
                .is_ok_and(|(target, _)| target == *b);
        let _usage = self.usage_persistence.gate.lock().await;
        let b = b.clone();
        let id = id.to_string();
        self.try_mutate_shares_with_usage_in_workspace(None, move |shares, usage| {
            persist_receipt(shares, usage, &b, &id, receipt, received, verified)
        })
        .await
        .map_err(|_| UNKNOWN)?
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mark_claude_model_cooldown(
        &self,
        identity: Option<(ProviderType, &str, u64)>,
        share_id: &str,
        runtime: &str,
        model: &str,
        until: i64,
        reason: &str,
        now: i64,
    ) {
        let mut tracker = self
            .share_model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tracker.mark(share_id, runtime, model, until, reason, now);
        if let (Some((CLAUDE, id, generation)), Some(entry)) = (
            identity,
            tracker
                .entries
                .get_mut(&share_model_cooldown_key(share_id, runtime, model)),
        ) {
            entry.claude = Some((id.to_string(), generation, now));
        }
    }

    pub(super) fn recover_claude_model_cooldowns(&self, a: &Account) {
        let (Some(q), Some(at)) = (&a.quota, a.quota_refreshed_at) else {
            return;
        };
        self.share_model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .retain(|key, entry| {
                if !entry.claude.as_ref().is_some_and(|(id, g, t)| {
                    id == &a.id && *g == a.auth_identity_generation && *t < at
                }) {
                    return true;
                }
                let window = match entry.reason.as_str() {
                    "anthropic_fable_7d_oi" => "seven_day_fable",
                    "anthropic_model_rate_limit" if key.model.starts_with("claude-opus-") => {
                        "seven_day_opus"
                    }
                    "anthropic_model_rate_limit" if key.model.starts_with("claude-sonnet-") => {
                        "seven_day_sonnet"
                    }
                    _ => return true,
                };
                !resets::available(q, window)
            });
    }
}

#[cfg(test)]
mod tests;
