//! The Router is a grantee, never a local login. A grant is scoped to
//! this registered installation and to the consenting owner's capacity pool.
use super::{ServerConfig, ServerStateInner, Share, ShareDescriptor};
use crate::clients::router::ingress::IngressContext;
use crate::domain::sharing::{
    router_contract::{descriptor_for_share, ShareSettingsPatch},
    shares::TokenMarketConsent,
};
use anyhow::{ensure, Context};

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

/// Bind the effective target and credential lineage without publishing
/// endpoint, secret slots, headers or a guessable digest of a credential.
fn source(
    s: &Share,
    cfg: &ServerConfig,
    providers: &crate::domain::providers::store::ProviderStore,
) -> Option<crate::domain::sharing::router_contract::MarketSource> {
    use crate::domain::{
        providers::model::AppKind,
        sharing::{capability_intent::grant_binding_fingerprint, router_contract::MarketSource},
    };
    use hmac::{Hmac, Mac};
    let key = &cfg.registered_router_identity()?.private_key;
    let (email, installation) = identity(cfg)?;
    let mut bindings = s.bindings.iter().filter(|b| b.app == AppKind::Codex);
    let provider = bindings.next()?.provider_id.clone();
    if bindings.next().is_some() {
        return None;
    }
    let p = providers.runtime_plan(AppKind::Codex, &provider)?;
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
            grant_binding_fingerprint(s, AppKind::Codex, &p),
            &p.extra_headers,
            &p.transport_policy.redirect_policy,
            p.transport_policy.direct_connection,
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
    Some(MarketSource {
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
            b.app.as_str() == "codex"
                && providers
                    .runtime_plan(b.app, &b.provider_id)
                    .is_some_and(|p| supported_driver(p.driver_id.as_str()))
        });
        // 17 is internal negotiation state. The base wire contract is v16.
        d.contract_version = if safe { version.min(16) } else { 15 };
        if version >= 17 {
            d.market_source = source(s, cfg, providers);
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
                if c.token_market_v2 && c.token_market_source {
                    17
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
        ensure!(
            !p.user_grants
                .as_ref()
                .is_some_and(|g| g.contains_key(&email)
                    || s.user_grants.get(&email).is_some_and(|g| g.active)),
            "TOKEN_MARKET_INCREMENTAL_GRANT_REQUIRED"
        );
        ensure!(
            !p.grant_capability_edits
                .as_ref()
                .is_some_and(|e| e.contains_key(&email)),
            "TOKEN_MARKET_TEXT_ONLY"
        );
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
        p.validated_market = Some(TokenMarketConsent {
            lifecycle: s
                .token_market
                .as_ref()
                .filter(|c| {
                    c.email == email
                        && c.matches(s, &installation)
                        && s.user_grants
                            .get(&email)
                            .is_some_and(|g| g.active && g.role == "token_market")
                })
                .map(|c| c.lifecycle.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            email,
            installation,
            owner,
            pool: s.capacity_pool_id.clone(),
        });
        Ok(())
    }

    /// Called only after signature and exact method, path and body verification.
    pub(crate) async fn accept_market_context(&self, ctx: &IngressContext, body: &[u8]) -> bool {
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
            || ctx.path_and_query != "/v1/responses"
            || meta.app != "codex"
            || !meta.order_id.starts_with("tm_")
            || meta.expires_at_ms <= chrono::Utc::now().timestamp_millis()
            || meta.buyer_scope.len() != 64
            || !meta.buyer_scope.bytes().all(|b| b.is_ascii_hexdigit())
            || !self.token_market_supported().await
            || match meta.execution_version {
                Some(2) => self.token_market_version().await < 16,
                None => false,
                _ => true,
            }
        {
            return false;
        }
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
            return false;
        };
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
        self.market_binding_current(ctx).await
    }

    async fn market_binding_current(&self, ctx: &IngressContext) -> bool {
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
        if *email != market
            || installation != ctx.installation_id
            || !matches!(
                (version, meta.execution_version),
                (15, None) | (16..=17, Some(2))
            )
            || meta.expires_at_ms <= chrono::Utc::now().timestamp_millis()
        {
            return false;
        }
        let Some(id) = ctx.share_id.as_deref() else {
            return false;
        };
        let providers = self.providers.read().await;
        let shares = self.shares.read().await;
        // This is a read-only recheck, not a second invocation. Other
        // requests may have exhausted the quota while we were queued.
        if shares
            .check_for_invocation(
                id,
                crate::domain::providers::model::AppKind::Codex,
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
                .any(|b| b.app.as_str() == "codex" && b.provider_id == meta.provider_id)
        {
            return false;
        }
        if version >= 17 {
            let Some(actual) = source(s, &cfg, &providers) else {
                return false;
            };
            let Some(a) = meta.admission.as_ref() else {
                return false;
            };
            if actual.binding != a.binding
                || actual.consent.as_ref() != Some(&a.consent)
                || actual.provider != meta.provider_id
                || !supported_driver(&actual.driver)
                || a.supplier.is_empty()
                || (a.supplier == "router_verified") != a.verification.is_some()
                || (actual.profile == "codex.custom_http" && a.verification.is_none())
                || a.verification.is_some() != a.valid_until.is_some()
                || a.valid_until.is_some_and(|end| meta.expires_at_ms > end)
            {
                return false;
            }
        } else if meta.admission.is_some() {
            return false;
        }
        let d = descriptor_for_share(s, &providers);
        d.support.codex
            && d.app_providers.codex.iter().any(|p| {
                p.id == meta.provider_id
                    && p.enabled
                    && p.provider_type.as_deref() == Some(&meta.provider_type)
                    && allowed(p, &meta.model)
            })
    }
}

/// Only tools the buyer runs. Hosted tools would run, and bill, inside the
/// seller's account. The Router removes them; this is the seller's own check.
fn buyer_tools_only(body: &serde_json::Value) -> bool {
    use serde_json::Value;
    fn local(list: &Value, nested: bool) -> bool {
        list.as_array().is_some_and(|tools| {
            tools.iter().all(|t| match t["type"].as_str() {
                Some("function" | "custom") => t["name"] != "image_gen.imagegen",
                Some("local_shell") => !nested,
                Some("tool_search") => !nested && t["execution"] == "client",
                Some("namespace") => {
                    !nested && t["name"] != "image_gen" && local(&t["tools"], true)
                }
                _ => false,
            })
        })
    }
    let declared = |v: &Value| v.get("tools").is_none_or(|t| local(t, false));
    let input = &body["input"];
    declared(body)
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

impl ServerStateInner {
    pub(crate) async fn market_identity(&self) -> Option<(String, String)> {
        identity(&self.config_snapshot().await)
    }

    /// Fetch the signed installation projection or the public model catalog. Never
    /// forward a Web session, and never accept a URL from the browser.
    pub(crate) async fn market_preview(&self, id: Option<&str>) -> serde_json::Value {
        use serde_json::{json, Value};
        let config = self.config_snapshot().await;
        let Some((email, _)) = identity(&config) else {
            return Value::Null;
        };
        let supported = self.token_market_supported().await;
        let mut view = json!({"email":email,"supported":supported});
        let Some(base) = config.router_api_base().filter(|_| supported) else {
            return view;
        };
        if let Some(id) = id {
            if let Ok(mut url) = url::Url::parse(config.router.url.as_deref().unwrap_or(base)) {
                if matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
                {
                    url.set_path("/token-market/");
                    url.set_query(None);
                    url.set_fragment(None);
                    url.query_pairs_mut()
                        .append_pair("view", "selling")
                        .append_pair("share", id);
                    view["scheduleUrl"] = json!(url.as_str());
                }
            }
        }
        let Ok(http) = crate::infra::http::direct_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(5))
            .build()
        else {
            return view;
        };
        let request = if let Some(id) = id {
            // Only the installation key is used. Do not forward any Web session.
            view["admissionReason"] = json!("check_router");
            if self.token_market_version().await < 17 {
                return view;
            }
            let Some(identity) = config.registered_router_identity() else {
                return view;
            };
            use crate::clients::router::client::{signed_request, SharePendingEditsPayload};
            let Ok(signed) = signed_request(
                identity,
                "token_market_supply",
                SharePendingEditsPayload {
                    share_ids: vec![id.to_owned()],
                    configured_support: None,
                },
            ) else {
                return view;
            };
            http.post(format!(
                "{}/v1/token-market/installation/supply",
                base.trim_end_matches('/')
            ))
            .json(&signed)
        } else {
            http.get(format!(
                "{}/v1/token-market/models",
                base.trim_end_matches('/')
            ))
        };
        let Ok(mut resp) = request.send().await else {
            return view;
        };
        if !resp.status().is_success() {
            return view;
        }
        let mut raw = Vec::new();
        while let Ok(Some(chunk)) = resp.chunk().await {
            if raw.len() + chunk.len() > 1024 * 1024 {
                return view;
            }
            raw.extend_from_slice(&chunk);
        }
        let Ok(catalog) = serde_json::from_slice::<Value>(&raw) else {
            return view;
        };
        if catalog["email"] != email {
            return view;
        }
        let providers = self.providers.read().await;
        let shares = self.shares.read().await;
        let share = id.and_then(|id| shares.get(id));
        if let Some(s) = share {
            let current = source(s, &config, &providers);
            if current.is_none()
                || json!(current) != catalog["source"]
                || catalog["configRevision"] != s.config_revision
            {
                return view;
            }
            view["admissionReason"] = catalog["admissionReason"].clone();
        }
        let descriptor = share.map(|s| descriptor_for_share(s, &providers));
        // One row for each supplier of a model, each with its own price.
        let mut models = Vec::new();
        let mut rates = Vec::new();
        let mut prices = Vec::new();
        for item in catalog["models"].as_array().into_iter().flatten() {
            let Some(model) = item["model"].as_str() else {
                continue;
            };
            let supplier = item["supplier"].as_str().or_else(|| {
                let sources = item["sources"].as_array()?;
                (sources.len() == 1).then(|| sources[0].as_str()).flatten()
            });
            if let (Some(s), Some(d)) = (share, descriptor.as_ref()) {
                if !d.support.codex
                    || !d.app_providers.codex.iter().any(|p| {
                        p.enabled
                            && supplier.is_some()
                            && s.bindings
                                .iter()
                                .any(|b| b.app.as_str() == "codex" && b.provider_id == p.id)
                            && allowed(p, model)
                    })
                {
                    continue;
                }
            } else if id.is_some() {
                continue;
            }
            if !models.contains(&model) {
                models.push(model);
            }
            if let (Some(supplier), Some(ppm)) = (supplier, item["coefficientPpm"].as_u64()) {
                if (1..=100_000_000).contains(&ppm) {
                    prices.push(json!({
                        "model":model, "supplier":supplier, "coefficientPpm":ppm,
                        "priced":item["price"].is_object()
                    }));
                }
            }
            if !rates.contains(&&item["coefficientPpm"]) {
                rates.push(&item["coefficientPpm"]);
            }
        }
        view["models"] = json!(models);
        view["prices"] = Value::Array(prices);
        view["commissionBps"] = catalog["commissionBps"].clone();
        // A single number is only true when everything here costs the same.
        view["coefficientPpm"] = match rates[..] {
            [one] => one.clone(),
            _ => serde_json::Value::Null,
        };
        view["open"] = catalog["open"].clone();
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
    sent: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
tokio::task_local! { pub(crate) static EXECUTION: ExecutionGate; }
pub(crate) fn active() -> bool {
    EXECUTION.try_with(|_| true).unwrap_or(false)
}
pub(crate) fn supported_driver(s: &str) -> bool {
    matches!(
        s,
        "http.openai_responses" | "oauth.openai_codex" | "oauth.grok_responses"
    )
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

impl ExecutionGate {
    pub(crate) fn time_rejection(&self) -> Option<&'static str> {
        permit_rejection(&self.ctx, self.received)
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
    ) -> Option<ExecutionGate> {
        let meta = ctx.token_market.as_ref()?;
        let p = self.providers.read().await.runtime_plan(
            crate::domain::providers::model::AppKind::Codex,
            &meta.provider_id,
        )?;
        if !supported_driver(p.driver_id.as_str()) {
            return None;
        }
        Some(ExecutionGate {
            received,
            ctx: ctx.clone(),
            fingerprint: p.runtime_fingerprint.clone(),
            sent: Default::default(),
        })
    }
    pub(crate) async fn market_permit(
        &self,
        provider: &str,
        fingerprint: &str,
        model: Option<&str>,
        wire: &[u8],
    ) -> bool {
        let Ok(gate) = EXECUTION.try_with(Clone::clone) else {
            return true;
        };
        let Some(meta) = gate.ctx.token_market.as_ref() else {
            return false;
        };
        if gate.sent()
            || provider != meta.provider_id
            || fingerprint != gate.fingerprint
            || model != Some(meta.model.as_str())
        {
            return false;
        }
        let Ok(doc) = serde_json::from_slice::<serde_json::Value>(wire) else {
            return false;
        };
        if !standard(&doc)
            || !buyer_tools_only(&doc)
            || doc["model"].as_str() != Some(meta.model.as_str())
        {
            return false;
        }
        let _guard = self.share_lifecycle.lock().await;
        if !self.market_binding_current(&gate.ctx).await {
            return false;
        }
        let providers = self.providers.read().await;
        if !providers
            .runtime_plan(crate::domain::providers::model::AppKind::Codex, provider)
            .is_some_and(|p| p.runtime_fingerprint == fingerprint)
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
    fn only_standard_responses_execute() {
        assert!(supported_driver("http.openai_responses"));
        assert!(!supported_driver("special.unverified"));
        assert!(standard(&serde_json::json!({})));
        for tier in ["ultrafast", "flex", "priority", "auto"] {
            assert!(!standard(&serde_json::json!({"service_tier":tier})))
        }
        assert!(!active());
    }
}
