//! The Router is a grantee, never a local login. A grant is scoped to
//! this registered installation and to the consenting owner's capacity pool.
use super::{ServerConfig, ServerStateInner, Share, ShareDescriptor};
use crate::clients::router::ingress::IngressContext;
use crate::domain::providers::{
    model::AppKind,
    token_market::{self as contract, app as market_app, Wire},
};
use crate::domain::sharing::router_contract::MarketExecution;
use crate::domain::sharing::{
    router_contract::{descriptor_for_share, ShareSettingsPatch},
    shares::TokenMarketConsent,
};
use anyhow::{ensure, Context};

/// The negotiated level at which this Client sells. A lower one is a released
/// Router without listings: grants stay readable, but nothing is for sale.
const LISTING: u16 = 19;

pub(crate) mod search;

pub(crate) fn identity(config: &ServerConfig) -> Option<(String, String)> {
    let installation = &config.registered_router_identity()?.installation_id;
    let host = config
        .router
        .domain
        .as_deref()
        .filter(|d| !d.is_empty())
        .or_else(|| config.router_api_base())?;
    let url = if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    };
    let parsed = reqwest::Url::parse(&url).ok()?;
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    Some((format!("token@{host}"), installation.clone()))
}

/// What the seller agreed to sell: this account, at this endpoint, with this
/// kind of model policy. Software revisions, proxy settings and request
/// filters are left out, so an upgrade never ends a listing.
fn target(p: &crate::domain::providers::runtime::ProviderRuntimePlan) -> serde_json::Value {
    use crate::domain::providers::runtime::RuntimeModelPolicy as Policy;
    serde_json::json!([
        p.provider_key,
        p.profile_id,
        p.driver_id,
        p.upstream_protocol,
        p.coding_plan,
        p.auth_ref,
        p.endpoint,
        p.extra_headers,
        match &p.model_policy {
            Policy::Passthrough { .. } => serde_json::json!("passthrough"),
            Policy::Single { upstream_model } => serde_json::json!(["single", upstream_model]),
        }
    ])
}

/// Bind the effective target and credential lineage without publishing
/// endpoint, secret slots, headers or a guessable digest of a credential.
fn source(
    app: AppKind,
    s: &Share,
    cfg: &ServerConfig,
    providers: &crate::domain::providers::store::ProviderStore,
) -> Option<crate::domain::sharing::router_contract::MarketSource> {
    use crate::domain::sharing::router_contract::MarketSource;
    use hmac::{Hmac, Mac};
    let key = &cfg.registered_router_identity()?.private_key;
    let (email, installation) = identity(cfg)?;
    let mut bindings = s.bindings.iter().filter(|b| b.app == app);
    let provider = bindings.next()?.provider_id.clone();
    if bindings.next().is_some() {
        return None;
    }
    let p = providers.runtime_plan(app, &provider)?;
    let digest = |data: Vec<u8>| -> Option<String> {
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).ok()?;
        mac.update(b"tokenswitch/market-source/v1/");
        mac.update(&data);
        Some(hex::encode(mac.finalize().into_bytes()))
    };
    let binding = digest(
        serde_json::to_vec(&(
            "binding",
            &installation,
            &s.id,
            &s.owner_email,
            &s.capacity_pool_id,
            target(&p),
            s.binding_history.iter().rev().find(|x| x.app == app),
        ))
        .ok()?,
    )?;
    let consent = s
        .token_market
        .as_ref()
        .filter(|c| c.email == email && c.matches(s, &installation))
        .and_then(|c| {
            s.user_grants
                .get(&email)
                .filter(|g| g.active && g.role == "token_market")?;
            digest(
                serde_json::to_vec(&("consent", &installation, &s.id, &email, &c.lifecycle))
                    .ok()?,
            )
        });
    let listing = consent
        .as_ref()
        .and_then(|_| s.token_market.as_ref())
        .map(|x| x.lifecycle.clone());
    Some(MarketSource {
        execution: Some(MarketExecution {
            revision: p.driver_contract_revision,
            apis: contract::apis(&p),
        }),
        interfaces: Default::default(),
        listing,
        version: Some(2),
        profile: p.profile_id.as_str().into(),
        driver: p.driver_id.as_str().into(),
        protocol: serde_json::to_value(&p.upstream_protocol)
            .ok()?
            .as_str()?
            .into(),
        binding,
        consent,
        provider,
    })
}

pub(super) fn project(
    d: &mut ShareDescriptor,
    s: &Share,
    cfg: &ServerConfig,
    version: u16,
    providers: &crate::domain::providers::store::ProviderStore,
) -> anyhow::Result<()> {
    let enabled = version >= 15 && s.grant_capabilities.is_some();
    if enabled {
        let safe = s.bindings.iter().any(|b| {
            providers
                .runtime_plan(b.app, &b.provider_id)
                .is_some_and(|p| !contract::apis(&p).is_empty())
        });
        d.contract_version = if safe { version.min(16) } else { 15 };
        if version >= LISTING {
            let mut all = [AppKind::Codex, AppKind::Claude, AppKind::Gemini]
                .into_iter()
                .filter_map(|a| {
                    source(a, s, cfg, providers).map(|source| (a.as_str().to_string(), source))
                });
            if let Some((_, mut root)) = all.next() {
                root.interfaces = all.collect();
                d.market_source = Some(root);
            }
        }
    }
    for g in d
        .user_grants
        .values_mut()
        .filter(|g| g.role == "token_market")
    {
        ensure!(enabled || !g.active, "TOKEN_MARKET_ROUTER_UPGRADE_REQUIRED");
        if !identity(cfg).is_some_and(|(email, installation)| {
            g.email == email
                && s.token_market
                    .as_ref()
                    .is_some_and(|x| x.email == email && x.matches(s, &installation))
        }) {
            g.role = "token_market_paused".into();
        }
    }
    Ok(())
}

impl ServerStateInner {
    pub(crate) async fn token_market_supported(&self) -> bool {
        self.token_market_version().await >= 15
    }
    pub(crate) async fn token_market_version(&self) -> u16 {
        let config = self.config_snapshot().await;
        self.router_quota_capability
            .read()
            .await
            .as_ref()
            .filter(|(base, id, at, c)| {
                c.token_market
                    && c.grant_capabilities
                    && at.elapsed().as_secs() < 300
                    && config.router_api_base() == Some(base.as_str())
                    && config
                        .registered_router_identity()
                        .is_some_and(|i| i.installation_id == *id)
            })
            .map_or(0, |(_, _, _, c)| {
                if c.token_market_v2 && c.token_market_listing && c.token_market_execution {
                    LISTING
                } else if c.token_market_v2 {
                    16
                } else {
                    15
                }
            })
    }

    pub(super) async fn validate_market_marker(
        &self,
        patch: &ShareSettingsPatch,
    ) -> anyhow::Result<()> {
        let marker = patch
            .edit_context
            .as_ref()
            .and_then(|x| x.token_market_email.as_ref());
        let market = identity(&self.config_snapshot().await).map(|x| x.0);
        let consent = market.as_ref().filter(|e| {
            patch
                .user_grant_edits
                .as_ref()
                .and_then(|edits| edits.get(*e))
                .is_some_and(|e| e.policy.is_some())
        });
        ensure!(marker == consent, "TOKEN_MARKET_CONSENT_REQUIRED");
        Ok(())
    }

    pub(super) async fn prepare_market_grant(
        &self,
        s: &Share,
        p: &mut ShareSettingsPatch,
    ) -> anyhow::Result<()> {
        p.validated_market = None;
        let Some((email, installation)) = identity(&self.config_snapshot().await) else {
            return Ok(());
        };
        let reserved = |k: &String| k.trim().eq_ignore_ascii_case(&email);
        ensure!(
            !p.user_grant_edits
                .as_ref()
                .is_some_and(|g| g.keys().any(|k| reserved(k) && k != &email)),
            "TOKEN_MARKET_LISTING_REQUIRED"
        );
        ensure!(
            !p.user_grants
                .as_ref()
                .is_some_and(|g| g.keys().any(reserved)
                    || s.user_grants.get(&email).is_some_and(|g| g.active)),
            "TOKEN_MARKET_INCREMENTAL_GRANT_REQUIRED"
        );
        ensure!(
            !p.grant_capability_edits
                .as_ref()
                .is_some_and(|e| e.keys().any(reserved)),
            "TOKEN_MARKET_TEXT_ONLY"
        );
        if p.edit_context
            .as_ref()
            .is_none_or(|ctx| ctx.token_market_email.as_deref() != Some(&email))
        {
            ensure!(
                !p.user_usage_edits
                    .as_ref()
                    .is_some_and(|m| m.keys().any(reserved))
                    && !p
                        .user_value_usage_initializations
                        .as_ref()
                        .is_some_and(|m| m.keys().any(reserved))
                    && !p
                        .user_quota_conversions
                        .as_ref()
                        .is_some_and(|m| m.keys().any(reserved)),
                "TOKEN_MARKET_LISTING_REQUIRED"
            );
        }
        let Some(policy) = p
            .user_grant_edits
            .as_ref()
            .and_then(|e| e.get(&email))
            .and_then(|e| e.policy.as_ref())
        else {
            return Ok(());
        };
        ensure!(
            policy
                .allowed_operations
                .as_ref()
                .is_none_or(|ops| ops.is_empty()),
            "TOKEN_MARKET_TEXT_ONLY"
        );
        ensure!(
            s.grant_capabilities.is_some() && self.token_market_supported().await,
            "TOKEN_MARKET_ROUTER_UPGRADE_REQUIRED"
        );
        ensure!(
            !s.user_grants
                .get(&email)
                .is_some_and(|g| g.active && g.role != "token_market"),
            "TOKEN_MARKET_IDENTITY_CONFLICT"
        );
        let owner = s
            .owner_email
            .clone()
            .context("TOKEN_MARKET_OWNER_REQUIRED")?;
        ensure!(
            owner != email && !s.capacity_pool_id.is_empty(),
            "TOKEN_MARKET_IDENTITY_CONFLICT"
        );
        let ctx = p
            .edit_context
            .as_ref()
            .filter(|x| {
                x.token_market_email.as_ref() == Some(&email)
                    && !x.market_targets.is_empty()
                    && x.market_targets.len() <= 400
                    && uuid::Uuid::parse_str(&x.operation_id).is_ok()
            })
            .context("TOKEN_MARKET_LISTING_REQUIRED")?;
        ensure!(
            self.token_market_version().await >= LISTING,
            "TOKEN_MARKET_ROUTER_UPGRADE_REQUIRED"
        );
        let cfg = self.config_snapshot().await;
        let providers = self.providers.read().await;
        let descriptor = descriptor_for_share(s, &providers);
        let unchanged = s.token_market.as_ref().is_some_and(|old| {
            old.email == email && old.matches(s, &installation) && old.targets == ctx.market_targets
        });
        for t in &ctx.market_targets {
            let app = market_app(&t.api).context("TOKEN_MARKET_API_UNSUPPORTED")?;
            let src = source(app, s, &cfg, &providers).context("TOKEN_MARKET_SOURCE_CHANGED")?;
            ensure!(
                src.binding == t.binding
                    && !t.supplier.is_empty()
                    && !t.model.is_empty()
                    && providers
                        .runtime_plan(app, &src.provider)
                        .is_some_and(|plan| contract::route(&plan, &t.api).is_some())
                    && (unchanged || callable(&descriptor, app, &src.provider, None, &t.model)),
                "TOKEN_MARKET_SOURCE_CHANGED"
            );
        }
        p.validated_market = Some(TokenMarketConsent {
            allow_web_search: ctx.market_web_search,
            lifecycle: ctx.operation_id.clone(),
            targets: ctx.market_targets.clone(),
            email,
            installation,
            owner,
            pool: s.capacity_pool_id.clone(),
        });
        Ok(())
    }

    /// Called only after signature and exact method, path and body verification.
    pub(crate) async fn accept_market_context(
        &self,
        ctx: &IngressContext,
        body: &[u8],
        search: &mut bool,
    ) -> bool {
        let Some(email) = ctx.user_email.as_ref() else {
            return ctx.token_market.is_none();
        };
        if ctx.token_market.is_none()
            && !email
                .trim()
                .get(..6)
                .is_some_and(|v| v.eq_ignore_ascii_case("token@"))
        {
            return true;
        }
        let cfg = self.config_snapshot().await;
        let Some((market, installation)) = identity(&cfg) else {
            return false;
        };
        let Some(meta) = &ctx.token_market else {
            if email.trim().eq_ignore_ascii_case(&market) {
                return false;
            }
            let shares = self.shares.read().await;
            return !ctx
                .share_id
                .as_ref()
                .and_then(|id| shares.get(id))
                .and_then(|s| s.user_grants.get(&email.trim().to_ascii_lowercase()))
                .is_some_and(|g| g.role.starts_with("token_market"));
        };
        if ctx.signature_version != crate::clients::router::ingress::SIGNATURE_VERSION_V2
            || email != &market
            || installation != ctx.installation_id
            || ctx.is_health_check
            || ctx.user_role.is_some()
            || ctx.method != "POST"
            || buyer_api(ctx).is_none()
            || !meta.order_id.starts_with("tm_")
            || meta.expires_at_ms <= chrono::Utc::now().timestamp_millis()
            || meta.buyer_scope.len() != 64
            || !meta.buyer_scope.bytes().all(|b| b.is_ascii_hexdigit())
            || !self.token_market_supported().await
            || meta.execution_version != Some(3)
            || self.token_market_version().await < LISTING
        {
            return false;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
            return false;
        };
        let api = buyer_api(ctx).unwrap_or_default();
        *search = search::requested(&v);
        if !search::valid(&v, api, *search) {
            return false;
        }
        if api != "responses" {
            return valid_payload(&v, &meta.model, buyer_api(ctx).unwrap_or(""))
                && self.market_binding_current(ctx, *search).await;
        }
        if v["model"].as_str() != Some(&meta.model)
            || v["store"] != false
            || v["prompt_cache_key"].as_str() != Some(&meta.buyer_scope)
            || [
                "previous_response_id",
                "conversation",
                "background",
                "prompt",
            ]
            .iter()
            .any(|k| v.get(k).is_some())
            || !standard(&v)
            || !buyer_tools_only(&v)
        {
            return false;
        }
        self.market_binding_current(ctx, *search).await
    }

    async fn market_binding_current(&self, ctx: &IngressContext, search: bool) -> bool {
        let Some(meta) = ctx.token_market.as_ref() else {
            return false;
        };
        let Some(email) = ctx.user_email.as_ref() else {
            return false;
        };
        let cfg = self.config_snapshot().await;
        let Some((market, installation)) = identity(&cfg) else {
            return false;
        };
        // A long admission wait can outlive the cached Router capability.
        // Require the negotiated profile again at the point of use.
        let version = self.token_market_version().await;
        let Some(api) = buyer_api(ctx) else {
            return false;
        };
        let Some(app) = market_app(api) else {
            return false;
        };
        if *email != market
            || installation != ctx.installation_id
            || version < LISTING
            || meta.execution_version != Some(3)
            || meta.expires_at_ms <= chrono::Utc::now().timestamp_millis()
        {
            return false;
        }
        let Some(id) = ctx.share_id.as_deref() else {
            return false;
        };
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        // This is a read-only recheck, not a second invocation. Other
        // requests may have exhausted the quota while we were queued.
        if shares
            .check_for_invocation(
                id,
                app,
                Some(email.as_str()),
                chrono::Utc::now().timestamp_millis(),
            )
            .is_err()
        {
            return false;
        }
        let Some(s) = shares.get(id) else {
            return false;
        };
        if search
            && (!search::consented(s, &market, &installation)
                || !providers
                    .runtime_plan(app, &meta.provider_id)
                    .is_some_and(|p| search::supported(&p, api, &accounts)))
        {
            return false;
        }
        if !s.enabled
            || s.status != "active"
            || s.free_access
            || s.config_revision != meta.config_revision
            || s.capacity_pool_id != meta.pool
            || !s
                .token_market
                .as_ref()
                .is_some_and(|x| x.email == market && x.matches(s, &installation))
            || !s.user_grants.get(email).is_some_and(|g| {
                g.active && g.role == "token_market" && g.revision == meta.grant_revision
            })
            || !s
                .bindings
                .iter()
                .any(|b| b.app == app && b.provider_id == meta.provider_id)
        {
            return false;
        }
        let Some(actual) = source(app, s, &cfg, &providers) else {
            return false;
        };
        let Some(a) = meta.admission.as_ref() else {
            return false;
        };
        if !s.token_market.as_ref().is_some_and(|g| {
            g.targets.iter().any(|t| {
                t.api == api
                    && t.binding == a.binding
                    && t.supplier == a.supplier
                    && (t.follow || t.model == meta.model)
            })
        }) || actual.binding != a.binding
            || actual.consent.as_ref() != Some(&a.consent)
            || actual.provider != meta.provider_id
            || providers
                .runtime_plan(app, &actual.provider)
                .is_none_or(|plan| contract::route(&plan, api).is_none())
            || a.supplier.is_empty()
            || (a.supplier == "router_verified") != a.verification.is_some()
            || (actual.profile.ends_with(".custom_http") && a.verification.is_none())
            || a.verification.is_some() != a.valid_until.is_some()
            || a.valid_until.is_some_and(|end| meta.expires_at_ms > end)
        {
            return false;
        }
        let d = descriptor_for_share(s, &providers);
        callable(
            &d,
            app,
            &meta.provider_id,
            Some(&meta.provider_type),
            &meta.model,
        )
    }
}

/// The only non-local exception is a validated top-level search declaration.
fn buyer_tools_only(body: &serde_json::Value) -> bool {
    use serde_json::Value;
    fn local(list: &Value, nested: bool, search: bool) -> bool {
        list.as_array().is_some_and(|tools| {
            tools.iter().all(|t| match t["type"].as_str() {
                Some("function" | "custom") => t["name"] != "image_gen.imagegen",
                Some("web_search") => search,
                Some("local_shell") => !nested,
                Some("tool_search") => !nested && t["execution"] == "client",
                Some("namespace") => {
                    !nested && t["name"] != "image_gen" && local(&t["tools"], true, false)
                }
                _ => false,
            })
        })
    }
    let declared = |v: &Value| v.get("tools").is_none_or(|t| local(t, false, false));
    let input = &body["input"];
    search::valid(body, "responses", search::requested(body))
        && body.get("tools").is_none_or(|t| local(t, false, true))
        && body
            .get("include")
            .is_none_or(|v| v == &serde_json::json!(["reasoning.encrypted_content"]))
        && (input.is_string()
            || input.as_array().is_some_and(|items| {
                items.iter().all(|item| {
                    declared(item)
                        && !item["type"].as_str().is_some_and(|t| {
                            matches!(
                                t,
                                "item_reference"
                                    | "web_search_call"
                                    | "image_generation_call"
                                    | "file_search_call"
                                    | "code_interpreter_call"
                                    | "computer_call"
                                    | "mcp_call"
                            )
                        })
                })
            }))
}

fn buyer_api(ctx: &IngressContext) -> Option<&'static str> {
    let meta = ctx.token_market.as_ref()?;
    let api = match ctx.path_and_query.as_str() {
        "/v1/responses" => "responses",
        "/v1/chat/completions" => "chat",
        "/v1/messages" => "messages",
        path if !meta.model.is_empty()
            && meta
                .model
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            && (path == format!("/v1beta/models/{}:generateContent", meta.model)
                || path
                    == format!(
                        "/v1beta/models/{}:streamGenerateContent?alt=sse",
                        meta.model
                    )) =>
        {
            "gemini"
        }
        _ => return None,
    };
    (market_app(api)?.as_str() == meta.app).then_some(api)
}

fn callable(
    d: &ShareDescriptor,
    app: AppKind,
    id: &str,
    kind: Option<&String>,
    model: &str,
) -> bool {
    let (on, items) = match app {
        AppKind::Codex => (d.support.codex, &d.app_providers.codex),
        AppKind::Claude => (d.support.claude, &d.app_providers.claude),
        AppKind::Gemini => (d.support.gemini, &d.app_providers.gemini),
    };
    on && items.iter().any(|p| {
        p.id == id
            && p.enabled
            && kind.is_none_or(|k| p.provider_type.as_ref() == Some(k))
            && allowed(p, model)
    })
}

fn valid_payload(doc: &serde_json::Value, model: &str, format: &str) -> bool {
    if !doc.is_object()
        || !standard(doc)
        || doc.get("store").is_some_and(|x| x != false)
        || (format != "gemini" && doc["model"].as_str() != Some(model))
        || [
            "previous_response_id",
            "conversation",
            "background",
            "cachedContent",
            "cached_content",
            "mcp_servers",
        ]
        .iter()
        .any(|k| doc.get(k).is_some())
    {
        return false;
    }
    if format == "responses" {
        return buyer_tools_only(doc);
    }
    search::valid(doc, format, search::requested(doc))
        && doc.get("tools").is_none_or(|tools| {
            tools.as_array().is_some_and(|items| {
                items.iter().all(|t| match format {
                    "messages" if t["type"] == "web_search_20250305" => true,
                    "messages" => {
                        t.get("type").is_none_or(|s| s == "custom")
                            && t["name"].is_string()
                            && t["input_schema"].is_object()
                    }
                    "chat" => t["type"] == "function" && t["function"]["name"].is_string(),
                    "gemini" => t.as_object().is_some_and(|o| {
                        o.len() == 1
                            && (t["functionDeclarations"].is_array()
                                || t["function_declarations"].is_array())
                    }),
                    _ => false,
                })
            })
        })
}

fn allowed(p: &crate::domain::sharing::router_contract::ShareAppProvider, model: &str) -> bool {
    use crate::domain::providers::runtime::RuntimeModelPolicy;
    match &p.model_policy {
        Some(RuntimeModelPolicy::Single { upstream_model }) => upstream_model == model,
        Some(RuntimeModelPolicy::Passthrough { request_filter }) => {
            request_filter.as_ref().is_none_or(|f| f.allows(model))
        }
        None => false,
    }
}

const SHARE_MARKET: (&str, &str) = ("/share-market/", "focus");
const TOKEN_MARKET: (&str, &str) = ("/token-market/", "share");

/// A seller page: its path, and the parameter that opens one Share there.
fn selling_url(config: &ServerConfig, (path, share): (&str, &str), id: &str) -> Option<String> {
    let base = config
        .router
        .url
        .as_deref()
        .or_else(|| config.router_api_base())?;
    let mut url = url::Url::parse(base).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    url.query_pairs_mut()
        .append_pair("view", "selling")
        .append_pair(share, id);
    Some(url.into())
}

/// Two polls: one unanswered read does not make the line flicker.
const MARKET_SALES_KEEP: std::time::Duration = std::time::Duration::from_secs(660);

#[derive(Debug)]
pub(super) struct MarketSales {
    base: String,
    installation: String,
    owner: Option<String>,
    at: std::time::Instant,
    items: std::collections::HashMap<String, serde_json::Value>,
}

impl MarketSales {
    async fn fetch(state: &ServerStateInner) -> anyhow::Result<Option<Self>> {
        let config = state.config_snapshot().await;
        if config.workspace.is_some() || state.market_workspace.management_locked() {
            return Ok(None);
        }
        let (Some(base), Some(identity)) = (
            config.router_api_base(),
            config.registered_router_identity(),
        ) else {
            return Ok(None);
        };
        let (base, installation) = (base.to_owned(), identity.installation_id.clone());
        let items = super::client::get_market_sales(&state.http_client().await, &config).await?;
        Ok(Some(Self {
            base,
            installation,
            owner: config.owner.email,
            at: std::time::Instant::now(),
            items,
        }))
    }

    fn sale(&self, config: &ServerConfig, id: &str) -> Option<serde_json::Value> {
        if config.workspace.is_some()
            || config.router_api_base()? != self.base
            || config.registered_router_identity()?.installation_id != self.installation
            || config.owner.email != self.owner
            || self.at.elapsed() > MARKET_SALES_KEEP
        {
            return None;
        }
        let mut sale = self.items.get(id)?.clone();
        let fields = sale.as_object_mut()?;
        fields.insert(
            "dailyUrl".into(),
            selling_url(config, SHARE_MARKET, id)?.into(),
        );
        fields.insert(
            "tokenUrl".into(),
            selling_url(config, TOKEN_MARKET, id)?.into(),
        );
        Some(sale)
    }
}

impl ServerStateInner {
    // An expired card cache cannot authorize moving a listed address.
    pub(crate) async fn switch_market_sales(
        &self,
    ) -> anyhow::Result<std::collections::HashMap<String, serde_json::Value>> {
        Ok(MarketSales::fetch(self)
            .await?
            .map(|sales| sales.items)
            .unwrap_or_default())
    }

    pub(super) async fn refresh_market_sales(&self) {
        match MarketSales::fetch(self).await {
            Ok(fresh) => *self.market_sales.write().await = fresh,
            // A refusal, such as an older Router's 404, restores the old card.
            // Anything else keeps the last answer until it expires.
            Err(error)
                if error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                    .is_some_and(|status| status.is_client_error()) =>
            {
                *self.market_sales.write().await = None;
            }
            Err(_) => {}
        }
    }

    /// A Share that was offline a moment ago is worth asking about again sooner.
    pub(super) async fn market_sales_unsettled(&self) -> bool {
        self.market_sales
            .read()
            .await
            .as_ref()
            .is_some_and(|sales| {
                sales
                    .items
                    .values()
                    .any(|sale| sale["token"]["status"] == "unavailable")
            })
    }

    pub(crate) async fn market_sale(
        &self,
        config: &ServerConfig,
        id: &str,
    ) -> Option<serde_json::Value> {
        if self.market_workspace.management_locked() {
            return None;
        }
        self.market_sales.read().await.as_ref()?.sale(config, id)
    }

    pub(crate) async fn market_identity(&self) -> Option<(String, String)> {
        identity(&self.config_snapshot().await)
    }

    /// Local display data only. Listing always happens on the registered Router.
    pub(crate) async fn market_preview(&self, id: Option<&str>) -> serde_json::Value {
        use serde_json::json;
        let config = self.config_snapshot().await;
        let Some((email, _)) = identity(&config) else {
            return serde_json::Value::Null;
        };
        let supported = self.token_market_version().await >= LISTING;
        let mut view = json!({"email":email,"supported":supported});
        if let Some(url) = id
            .filter(|_| supported)
            .and_then(|id| selling_url(&config, TOKEN_MARKET, id))
        {
            view["scheduleUrl"] = json!(url);
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::buyer_tools_only;
    use serde_json::json;

    #[test]
    fn a_market_request_never_runs_tools_in_the_sellers_account() {
        let hosted = [
            json!({"type":"web_search"}),
            json!({"type":"image_generation"}),
            json!({"type":"mcp","server_url":"https://example.test"}),
            json!({"type":"tool_search","execution":"server"}),
            json!({"type":"namespace","name":"image_gen","tools":[]}),
            json!({"type":"function","name":"image_gen.imagegen"}),
            json!({"type":"namespace","name":"n","tools":[{"type":"web_search"}]}),
        ];
        for tool in hosted {
            for body in [
                json!({"input":"hi","tools":[tool]}),
                json!({"input":[{"type":"additional_tools","tools":[tool]}]}),
            ] {
                assert!(!buyer_tools_only(&body), "{body}");
            }
        }
        for body in [
            json!({"input":[{"type":"item_reference","id":"msg_1"}]}),
            json!({"input":[{"type":"web_search_call"}]}),
            json!({"input":"hi","include":["web_search_call.results"]}),
            json!({"input":"hi","tools":{}}),
            json!({}),
        ] {
            assert!(!buyer_tools_only(&body), "{body}");
        }
        assert!(buyer_tools_only(&json!({"input":"hi"})));
        assert!(buyer_tools_only(&json!({
            "include":["reasoning.encrypted_content"],
            "tools":[{"type":"function","name":"exec"},{"type":"custom","name":"patch"},
                {"type":"local_shell"},{"type":"tool_search","execution":"client"},
                {"type":"namespace","name":"mcp","tools":[{"type":"function","name":"a"}]}],
            "input":[{"type":"additional_tools","tools":[{"type":"function","name":"b"}]},
                {"type":"function_call","call_id":"1","name":"exec","arguments":"{}"},
                {"type":"function_call_output","call_id":"1","output":"ok"}]
        })));
    }
}

// Set only by the ingress middleware after authenticating the complete body.
// HTTP headers cannot opt in to or out of this scope.
#[derive(Clone)]
pub(crate) struct ExecutionGate {
    received: std::time::Instant,
    ctx: IngressContext,
    fingerprint: String,
    wire: Wire,
    search: bool,
    sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
    refused: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
tokio::task_local! { pub(crate) static EXECUTION: ExecutionGate; }
pub(crate) fn active() -> bool {
    EXECUTION.try_with(|_| true).unwrap_or(false)
}
fn standard(v: &serde_json::Value) -> bool {
    v.get("service_tier")
        .is_none_or(|x| matches!(x.as_str(), Some("standard" | "default")))
}
// Never extend a signed start deadline if the wall clock moves backwards
// during admission. A timestamp in the future by more than a second is a
// detectable clock fault even within the outer ingress tolerance.
fn time_rejection(issued: i64, expires: i64, local: i64, elapsed: i64) -> Option<&'static str> {
    let lower = issued.saturating_add(elapsed);
    if local.max(lower) >= expires {
        Some("token_market_permit_expired")
    } else if lower.saturating_sub(local) > 1000 {
        Some("token_market_clock_skew")
    } else {
        None
    }
}

pub(crate) fn permit_rejection(
    ctx: &IngressContext,
    received: std::time::Instant,
) -> Option<&'static str> {
    let meta = ctx.token_market.as_ref()?;
    time_rejection(
        ctx.issued_at_ms,
        meta.expires_at_ms,
        chrono::Utc::now().timestamp_millis(),
        received.elapsed().as_millis() as i64,
    )
}

/// A dedicated transport has already built a typed request. Never accept
/// its send on a generic HTTP route, or infer a default response format.
pub(crate) enum MarketSend<'a> {
    Http(&'a [u8], &'a str),
    Dedicated(Wire),
}
impl MarketSend<'_> {
    #[cfg(test)]
    fn matches(self, wire: Wire, model: &str) -> bool {
        self.allowed(wire, model, false)
    }
    fn allowed(self, wire: Wire, model: &str, search: bool) -> bool {
        let (body, url) = match self {
            Self::Dedicated(kind) => {
                return !search
                    && wire == kind
                    && matches!(
                        kind,
                        Wire::Zen
                            | Wire::Buddy
                            | Wire::Qoder
                            | Wire::Kiro
                            | Wire::Trae
                            | Wire::Devin
                    )
            }
            Self::Http(bytes, url) => (bytes, url),
        };
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(body) else {
            return false;
        };
        if search::requested(&doc) != search {
            return false;
        }
        let format = match wire {
            Wire::Chat => "chat",
            Wire::Messages => "messages",
            Wire::Gemini => {
                let Ok(url) = reqwest::Url::parse(url) else {
                    return false;
                };
                if !["generateContent", "streamGenerateContent"]
                    .iter()
                    .any(|op| url.path().ends_with(&format!("/models/{model}:{op}")))
                {
                    return false;
                }
                "gemini"
            }
            Wire::Responses => "responses",
            Wire::Bedrock => {
                let Ok(url) = reqwest::Url::parse(url) else {
                    return false;
                };
                let escaped: String =
                    url::form_urlencoded::byte_serialize(model.as_bytes()).collect();
                return ["converse", "converse-stream"]
                    .iter()
                    .any(|op| url.path() == format!("/model/{escaped}/{op}"))
                    && url.query().is_none()
                    && standard(&doc)
                    && doc["messages"].is_array()
                    && doc.get("model").is_none()
                    && doc.get("toolConfig").is_none_or(|config| {
                        config["tools"].as_array().is_some_and(|tools| {
                            tools.iter().all(|t| {
                                t.as_object().is_some_and(|o| o.len() == 1)
                                    && t["toolSpec"]["name"].is_string()
                                    && t["toolSpec"]["inputSchema"]["json"].is_object()
                            })
                        })
                    });
            }
            _ => return false,
        };
        valid_payload(&doc, model, format)
    }
}

impl ExecutionGate {
    pub(crate) fn time_rejection(&self) -> Option<&'static str> {
        permit_rejection(&self.ctx, self.received)
    }
    /// Why nothing left this Client. The Router may then try another seller.
    pub(crate) fn refusal(&self) -> Option<&'static str> {
        if self.sent() {
            return None;
        }
        self.time_rejection().or_else(|| {
            self.refused
                .load(std::sync::atomic::Ordering::Acquire)
                .then_some("token_market_refused")
        })
    }
    pub(crate) fn sent(&self) -> bool {
        self.sent.load(std::sync::atomic::Ordering::Acquire)
    }
}
impl ServerStateInner {
    pub(crate) async fn market_gate(
        &self,
        ctx: &IngressContext,
        received: std::time::Instant,
        search: bool,
    ) -> Option<ExecutionGate> {
        let meta = ctx.token_market.as_ref()?;
        let p = self
            .providers
            .read()
            .await
            .runtime_plan(market_app(buyer_api(ctx)?)?, &meta.provider_id)?;
        let wire = contract::route(&p, buyer_api(ctx)?)?;
        Some(ExecutionGate {
            search,
            received,
            ctx: ctx.clone(),
            fingerprint: p.runtime_fingerprint.clone(),
            wire,
            sent: Default::default(),
            refused: Default::default(),
        })
    }
    pub(crate) async fn market_permit(
        &self,
        provider: &str,
        fingerprint: &str,
        model: Option<&str>,
        outgoing: MarketSend<'_>,
    ) -> bool {
        let Ok(gate) = EXECUTION.try_with(Clone::clone) else {
            return true;
        };
        let allowed = self
            .market_allows(&gate, provider, fingerprint, model, outgoing)
            .await;
        if !allowed {
            gate.refused
                .store(true, std::sync::atomic::Ordering::Release);
        }
        allowed
    }

    async fn market_allows(
        &self,
        gate: &ExecutionGate,
        provider: &str,
        fingerprint: &str,
        model: Option<&str>,
        outgoing: MarketSend<'_>,
    ) -> bool {
        let Some(meta) = gate.ctx.token_market.as_ref() else {
            return false;
        };
        if gate.sent()
            || provider != meta.provider_id
            || fingerprint != gate.fingerprint
            || model != Some(meta.model.as_str())
            || !outgoing.allowed(gate.wire, &meta.model, gate.search)
        {
            return false;
        }
        let Some(app) = buyer_api(&gate.ctx).and_then(market_app) else {
            return false;
        };
        let _guard = self.share_lifecycle.lock().await;
        if !self.market_binding_current(&gate.ctx, gate.search).await {
            return false;
        }
        let providers = self.providers.read().await;
        if providers
            .runtime_plan(app, provider)
            .is_none_or(|p| p.runtime_fingerprint != fingerprint)
        {
            return false;
        }
        gate.time_rejection().is_none()
            && !gate.sent.swap(true, std::sync::atomic::Ordering::AcqRel)
    }
}

#[cfg(test)]
mod market_contract_tests {
    use super::*;
    #[tokio::test]
    async fn sale_cache_is_owner_only_and_a_missing_endpoint_clears_it() {
        use crate::state::tests::{configure_registered_test_router, test_state};
        use axum::{extract::Query, routing::get, Json, Router};
        use serde_json::json;
        use std::collections::HashMap;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = test_state();
        configure_registered_test_router(&state, &base, "mine").await;
        let config = state.config_snapshot().await;
        let key = config.registered_router_identity().unwrap().clone();
        let app = Router::new().route("/v1/installations/market-sales", get(move |Query(q): Query<HashMap<String, String>>| async move {
            assert_eq!(q["installationId"], "mine");
            assert_eq!(q["signature"], crate::clients::router::client::sign_payload(
                &key, "get_installation_market_sales", &json!({}), q["timestampMs"].parse().unwrap(), &q["nonce"]
            ).unwrap());
            Json(json!({"items":{"s&1":{"daily":{"status":"paused"},"token":{"status":"unavailable"},"affectedBuyers":2}}}))
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert!(!state.market_sales_unsettled().await);
        state.refresh_market_sales().await;
        assert!(state.market_sales_unsettled().await);
        let sale = state.market_sale(&config, "s&1").await.unwrap();
        assert_eq!(
            sale["dailyUrl"],
            format!("{base}/share-market/?view=selling&focus=s%261")
        );
        assert_eq!(
            sale["tokenUrl"],
            format!("{base}/token-market/?view=selling&share=s%261")
        );
        assert_eq!(sale["affectedBuyers"], 2);
        assert!(state.market_sale(&config, "other").await.is_none());
        let mut changed = config.clone();
        changed.router.identity.as_mut().unwrap().installation_id = "other".into();
        assert!(state.market_sale(&changed, "s&1").await.is_none());
        let mut tenant = config.clone();
        tenant.workspace = Some(crate::market_lease::Grant {
            tenant_email: "renter@example.org".into(),
            lease_id: "l".into(),
            alias: "rent".into(),
            buyer_id: None,
            expires_at: i64::MAX,
        });
        assert!(state.market_sale(&tenant, "s&1").await.is_none());
        let mut down = config.clone();
        down.router.api_base = Some("http://127.0.0.1:1".into());
        state.replace_config(down).await.unwrap();
        state.refresh_market_sales().await;
        assert!(state.market_sale(&config, "s&1").await.is_some());
        let mut old = config.clone();
        old.router.api_base = Some(format!("{base}/old"));
        state.replace_config(old).await.unwrap();
        state.refresh_market_sales().await;
        assert!(state.market_sale(&config, "s&1").await.is_none());
        server.abort();
    }

    #[test]
    fn market_deadline_is_exclusive_and_does_not_move_with_the_clock() {
        assert_eq!(time_rejection(1000, 3000, 2999, 1999), None);
        assert_eq!(
            time_rejection(1000, 3000, 3000, 10),
            Some("token_market_permit_expired")
        );
        assert_eq!(
            time_rejection(1000, 3000, 2800, 2000),
            Some("token_market_permit_expired")
        );
        assert_eq!(
            time_rejection(1000, 3000, 1000, 1100),
            Some("token_market_clock_skew")
        );
    }
    #[test]
    fn market_payload_keeps_api_and_tool_boundaries() {
        use serde_json::json;
        let local = json!({"model":"m","tools":[{"type":"function","function":{"name":"foo"}}]});
        assert!(valid_payload(&local, "m", "chat"));
        assert!(!valid_payload(&local, "m", "messages"));
        assert!(!valid_payload(&local, "n", "chat"));
        assert!(valid_payload(
            &json!({"model":"m","tools":[{"name":"calc","input_schema":{}}]}),
            "m",
            "messages"
        ));
        for api in ["chat", "messages", "gemini"] {
            assert!(!valid_payload(
                &json!({"model":"m","tools":[{"googleSearch":{}}]}),
                "m",
                api
            ));
            assert!(!valid_payload(&json!({"model":"m","store":true}), "m", api));
        }
    }
    #[test]
    fn market_permits_only_the_reviewed_transport_and_resolved_model() {
        for dedicated in [
            Wire::Buddy,
            Wire::Devin,
            Wire::Qoder,
            Wire::Trae,
            Wire::Kiro,
            Wire::Zen,
        ] {
            assert!(MarketSend::Dedicated(dedicated).matches(dedicated, "m"));
            assert!(!MarketSend::Dedicated(dedicated).matches(Wire::Chat, "m"));
            assert!(!MarketSend::Http(br#"{"model":"m"}"#, "").matches(dedicated, "m"));
        }
        let claude = br#"{"model":"m","messages":[],"tools":[{"name":"f","input_schema":{}}]}"#;
        assert!(MarketSend::Http(claude, "").matches(Wire::Messages, "m"));
        assert!(!MarketSend::Http(claude, "").matches(Wire::Messages, "wrong"));
        assert!(!MarketSend::Http(claude, "").matches(Wire::Responses, "m"));
        let bedrock=br#"{"messages":[],"toolConfig":{"tools":[{"toolSpec":{"name":"f","inputSchema":{"json":{}}}}]}}"#;
        let url = "https://mock.invalid/model/x.y%3A0/converse-stream";
        assert!(MarketSend::Http(bedrock, url).matches(Wire::Bedrock, "x.y:0"));
        assert!(!MarketSend::Http(bedrock, url).matches(Wire::Bedrock, "x.y:1"));
        assert!(!MarketSend::Http(
            br#"{"messages":[],"toolConfig":{"tools":[{"cachePoint":{}}]}}"#,
            url
        )
        .matches(Wire::Bedrock, "x.y:0"));
        let url = "https://mock.invalid/v1beta/models/ok:generateContent";
        assert!(MarketSend::Http(b"{}", url).matches(Wire::Gemini, "ok"));
        assert!(!MarketSend::Http(b"{}", url).matches(Wire::Gemini, "wrong"));
    }
    #[test]
    fn dedicated_drivers_must_be_explicitly_enabled() {
        assert!(market_app("unverified").is_none());
        assert!(standard(&serde_json::json!({})));
        for tier in ["ultrafast", "flex", "priority", "auto"] {
            assert!(!standard(&serde_json::json!({"service_tier":tier})))
        }
        assert!(!active());
    }
}
