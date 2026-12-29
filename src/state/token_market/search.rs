//! Search is an opt-in exception to the local-tool rule. It must survive
//! translation on the same wire, with its call limit intact.
use super::*;
use crate::domain::{
    accounts::store::AccountStore,
    providers::{runtime::ProviderRuntimePlan, share_operations::market_search_supported},
    sharing::{capability_intent::binding_fingerprint, shares::callable_bindings},
    usage::value_pricing::codex_tools,
};
use serde_json::{json, Value};

pub(crate) fn active() -> bool {
    EXECUTION.try_with(|gate| gate.search).unwrap_or(false)
}

pub(super) fn consented(share: &Share, email: &str, installation: &str) -> bool {
    share.token_market.as_ref().is_some_and(|c| {
        c.allow_web_search == Some(true) && c.email == email && c.matches(share, installation)
    })
}

pub(super) fn supported(p: &ProviderRuntimePlan, api: &str, accounts: &AccountStore) -> bool {
    matches!(
        (api, contract::route(p, api), p.driver_id.as_str()),
        (
            "messages",
            Some(Wire::Messages),
            "http.anthropic_messages" | "oauth.claude_messages"
        ) | (
            "responses",
            Some(Wire::Responses),
            "http.openai_responses" | "oauth.openai_codex"
        )
    ) && market_search_supported(p, Some(accounts))
}

impl ServerStateInner {
    pub(in crate::state) async fn market_search_shares(&self, hosted: bool) -> Value {
        let cfg = self.config_snapshot().await;
        let mut report = json!({"shares":{}});
        let Some((email, installation)) = identity(&cfg) else {
            return report;
        };
        // This revision identifies the installed resource prices. The Router
        // intersects them with the current market tariff for each model.
        let price = crate::state::share_value_quota::scope(&cfg, "", &email)
            .ok()
            .and_then(|scope| {
                crate::repository::server_sqlite::value_quota::capability_snapshot(
                    &self.config_dir,
                    &scope,
                )
                .ok()
                .flatten()
            })
            .filter(|(_, snapshot)| snapshot.schema_version == 2);
        report["revision"] = json!(price.as_ref().map(|(revision, _)| revision));
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        for s in &shares.shares {
            if s.grant_capabilities.is_none() {
                continue;
            }
            for (app, id) in callable_bindings(s, &providers) {
                let api = match app {
                    AppKind::Codex => "responses",
                    AppKind::Claude => "messages",
                    _ => continue,
                };
                let Some(p) = providers.runtime_plan(app, &id) else {
                    continue;
                };
                let codex = p.driver_id.as_str() == "oauth.openai_codex";
                if (codex && !hosted) || !supported(&p, api, &accounts) {
                    continue;
                }
                let Some(src) = source(app, s, &cfg, &providers) else {
                    continue;
                };
                let codex_binding = codex
                    .then(|| codex_tools::billing_binding(&installation, &binding_fingerprint(&p)));
                let key = if app == AppKind::Claude {
                    "tool.web_search"
                } else {
                    crate::domain::usage::value_pricing::market_search::RESPONSES
                };
                // Null distinguishes an unpriced wire from an unsupported one.
                // The signed revision lets Router check the exact model too.
                let priced = price.as_ref().is_some_and(|(_, snapshot)| {
                    snapshot.models.values().any(|m| {
                        m.resources
                            .get(key)
                            .is_some_and(|v| v.parse::<i64>().is_ok_and(|n| n > 0))
                            && codex_binding.as_deref().is_none_or(|b| {
                                codex_tools::verification(&m.resources, b, key).is_some()
                            })
                    })
                });
                report["shares"][&s.id][api] = if priced {
                    json!({"binding":src.binding,"codexBinding":codex_binding})
                } else {
                    Value::Null
                };
            }
        }
        report
    }
}

fn search(t: &Value) -> bool {
    t["type"]
        .as_str()
        .is_some_and(|s| s.starts_with("web_search"))
}
pub(super) fn requested(doc: &Value) -> bool {
    doc["tools"]
        .as_array()
        .is_some_and(|ts| ts.iter().any(search))
}
fn only(v: &Value, keys: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())))
}
fn domains(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
}
pub(super) fn valid(doc: &Value, api: &str, allowed: bool) -> bool {
    let mut tools = doc["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| search(t));
    let Some(t) = tools.next() else {
        return !search(&doc["tool_choice"]);
    };
    if !allowed
        || tools.next().is_some()
        || t.get("user_location").is_some_and(|v| {
            !only(v, &["type", "city", "country", "region", "timezone"])
                || !v.as_object().unwrap().values().all(Value::is_string)
        })
    {
        return false;
    }
    match api {
        "messages" => {
            t["type"] == "web_search_20250305"
                && t["name"] == "web_search"
                && only(
                    t,
                    &[
                        "type",
                        "name",
                        "max_uses",
                        "allowed_domains",
                        "blocked_domains",
                        "user_location",
                    ],
                )
                && t["max_uses"].as_u64().is_some_and(|n| (1..=5).contains(&n))
                && ["allowed_domains", "blocked_domains"]
                    .iter()
                    .all(|k| t.get(k).is_none_or(domains))
        }
        "responses" => {
            t["type"] == "web_search"
                && only(
                    t,
                    &[
                        "type",
                        "external_web_access",
                        "filters",
                        "user_location",
                        "search_context_size",
                    ],
                )
                && t.get("filters")
                    .is_none_or(|v| only(v, &["allowed_domains"]) && domains(&v["allowed_domains"]))
                && t.get("external_web_access").is_none_or(Value::is_boolean)
                && t.get("search_context_size").is_none_or(Value::is_string)
                && doc["max_tool_calls"]
                    .as_u64()
                    .is_some_and(|n| (1..=codex_tools::MAX_CALLS).contains(&n))
        }
        _ => false,
    }
}

/// Value quotas use the same frozen resource dimensions as the market.
/// OAuth Codex already activates its own verified plan in the quota transaction.
pub(crate) fn bound(
    plan: &mut crate::domain::usage::value_pricing::ResourcePlan,
    body: &Value,
    api: AppKind,
) {
    use crate::domain::usage::value_pricing::market_search;
    if !active()
        || plan.codex_tools.is_some()
        || plan.quantities.remove("tool.web_search").is_none()
    {
        return;
    }
    let (key, n) = if api == AppKind::Claude {
        (
            market_search::MESSAGES,
            body["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| search(t))
                .and_then(|t| t["max_uses"].as_u64())
                .unwrap_or(5),
        )
    } else {
        (
            market_search::RESPONSES,
            body["max_tool_calls"]
                .as_u64()
                .unwrap_or(codex_tools::MAX_CALLS),
        )
    };
    plan.quantities.insert(key.into(), n);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_is_bounded_and_must_match_the_signed_request() {
        for (api, wire, mut body) in [
            (
                "messages",
                Wire::Messages,
                json!({"model":"m","tools":[{"name":"web_search","type":"web_search_20250305","max_uses":5}]}),
            ),
            (
                "responses",
                Wire::Responses,
                json!({"model":"m","input":"hi","max_tool_calls":2,"tools":[{"type":"web_search","filters":{"allowed_domains":["example.org"]}}]}),
            ),
        ] {
            let bytes = serde_json::to_vec(&body).unwrap();
            assert!(!valid(&body, api, false));
            assert!(!MarketSend::Http(&bytes, "").allowed(wire, "m", false));
            assert!(MarketSend::Http(&bytes, "").allowed(wire, "m", true));
            for other in [
                "web_search",
                "image_generation",
                "code_interpreter",
                "web_fetch",
                "mcp",
                "file_search",
            ] {
                body["tools"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"type":other}));
                assert!(!valid_payload(&body, "m", api));
                body["tools"].as_array_mut().unwrap().pop();
            }
            body["tools"][0]["extra"] = json!(true);
            assert!(!valid(&body, api, true));
        }
        for v in [
            json!({"type":"web_search","filters":{"allowed_domains":[],"extra":1}}),
            json!({"type":"web_search","user_location":{"code":"x"}}),
        ] {
            assert!(!valid(
                &json!({"tools":[v],"max_tool_calls":2}),
                "responses",
                true
            ));
        }
    }
}
