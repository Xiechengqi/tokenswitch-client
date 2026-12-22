//! Side-by-side management discovery. No row from the comparison is fed
//! to the generation parser. Keep only bounded, typed display fields.
use super::*;
use crate::domain::codebuddy::BuddyClientIdentity;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Agents {
    pub cli: Option<Vec<String>>,
    product: Vec<String>,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MODEL_ID_BYTES
        && id.trim() == id
        && !id.chars().any(char::is_control)
}

pub(super) fn agents(value: &Value, identity: BuddyClientIdentity) -> Result<Agents, String> {
    let Some(raw) = value
        .pointer("/data/agents")
        .or_else(|| value.get("agents"))
    else {
        return Ok(Agents::default());
    };
    let mut cli = None;
    let mut product = None;
    // The product channel is advisory. A malformed definition there must
    // never make an otherwise valid CLI generation catalog unavailable.
    let mut visit = |name: &str, entry: &Value| -> Result<(), String> {
        let parse_ids = || -> Result<Vec<String>, String> {
            let models = entry
                .get("models")
                .and_then(Value::as_array)
                .filter(|a| a.len() <= MAX_MODEL_CATALOG_ENTRIES)
                .ok_or("Buddy agent models must be a bounded array")?;
            let mut ids = Vec::new();
            for raw in models {
                let id = raw
                    .as_str()
                    .filter(|id| valid_id(id))
                    .ok_or("Buddy agent has an invalid model id")?;
                if !ids.iter().any(|s| s == id) {
                    ids.push(id.to_owned());
                }
            }
            Ok(ids)
        };
        if name.eq_ignore_ascii_case(identity.catalog_agent()) {
            if cli.is_some() {
                return Err("Buddy catalog contains duplicate active agents".into());
            }
            cli = Some(parse_ids()?);
        } else if name.eq_ignore_ascii_case(identity.product_agent()) {
            product = Some(if product.is_some() {
                Vec::new()
            } else {
                parse_ids().unwrap_or_default()
            });
        }
        Ok(())
    };
    match raw {
        Value::Array(list) if list.len() <= MAX_MODEL_CATALOG_ENTRIES => {
            for entry in list {
                visit(
                    entry["name"]
                        .as_str()
                        .ok_or("Buddy agent is missing name")?,
                    entry,
                )?;
            }
        }
        Value::Object(map) if map.len() <= MAX_MODEL_CATALOG_ENTRIES => {
            for (name, entry) in map {
                if entry
                    .get("name")
                    .is_some_and(|n| !n.as_str().is_some_and(|s| s.eq_ignore_ascii_case(name)))
                {
                    return Err("Buddy agent name does not match its key".into());
                }
                visit(name, entry)?;
            }
        }
        _ => return Err("Buddy agents must be a bounded array or object".into()),
    }
    // Absence of the entire field is the sole legacy format. Neither an
    // explicit empty list nor a product-only list can grant CLI access.
    Ok(Agents {
        cli: Some(cli.unwrap_or_default()),
        product: product.unwrap_or_default(),
    })
}

fn name(entry: &Value) -> Option<&str> {
    entry
        .get("name")?
        .as_str()
        .map(str::trim)
        .filter(|s| valid_id(s))
}

fn row(entry: &Value, id: &str, reason: &str, product_channel: bool) -> Value {
    json!({
        "id":id, "displayName":name(entry), "reason":reason, "productChannel":product_channel,
        "contextWindow":positive_u64(entry.pointer("/contextWindow/defaultLength"))
            .or_else(||positive_u64(entry.get("maxInputTokens"))).filter(|n| *n <= u32::MAX as u64),
    })
}

pub(super) fn preview(
    entries: &[Value],
    channels: &Agents,
    identity: BuddyClientIdentity,
    site: CodeBuddySite,
    exclusions: &BTreeMap<String, BuddyModelExclusion>,
) -> Value {
    let mut rows = Vec::new();
    let mut active = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in entries {
        let id = entry["id"].as_str().expect("validated ID");
        seen.insert(id);
        let reason = exclusions.get(id);
        if !matches!(
            reason,
            Some(BuddyModelExclusion::InactiveAgent | BuddyModelExclusion::Disabled)
        ) {
            active.push(id);
        }
        if let Some(reason) = reason {
            rows.push(row(
                entry,
                id,
                reason.as_str(),
                channels.product.iter().any(|v| v == id),
            ));
        }
    }
    if let Some(cli) = &channels.cli {
        active.sort_by_key(|id| cli.iter().position(|s| s == id));
    }
    // An agent can advertise an ID without providing a model definition.
    for id in channels.cli.iter().flatten().chain(&channels.product) {
        if seen.insert(id) {
            rows.push(row(
                &Value::Null,
                id,
                "missing_metadata",
                channels.product.contains(id),
            ));
        }
    }
    json!({
        "site":site.as_str(), "revision":identity.revision(), "agent":identity.catalog_agent(),
        "comparisonRevision":identity.comparison(site).revision,
        "total":entries.len(), "active":active, "legacy":channels.cli.is_none(),
        "rows":rows,
    })
}

pub(crate) fn attach_comparison(
    catalog: &mut FetchedCodeBuddyModelCatalog,
    value: Option<&Value>,
    identity: BuddyClientIdentity,
) {
    let Some(detail) = catalog.discovery.as_mut() else {
        return;
    };
    let Some((channel, entries)) = value.and_then(|value| comparison(value, identity)) else {
        detail["comparison"] = json!({"available":false});
        return;
    };
    let active: BTreeSet<_> = detail["active"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let other: BTreeSet<_> = channel.iter().map(String::as_str).collect();
    let added: Vec<_> = other.difference(&active).copied().collect();
    let removed: Vec<_> = active.difference(&other).copied().collect();
    let extra: Vec<_> = added
        .iter()
        .filter(|&&id| {
            !catalog.exclusions.contains_key(id) && !catalog.capabilities.contains_key(id)
        })
        .map(|&id| row(entries[id], id, "comparison_only", false))
        .collect();
    let mut reduced = Vec::new();
    for id in active.intersection(&other).copied() {
        let Some(current) = catalog.capabilities.get(id) else {
            continue;
        };
        let compared = entries[id]
            .as_object()
            .and_then(|obj| codebuddy_model_capability(id, obj).ok());
        if compared.is_none_or(|next| {
            current.supports_tools && !next.supports_tools
                || current.supports_images && !next.supports_images
                || current.context_window > next.context_window
                || current.max_input_tokens > next.max_input_tokens
                || current.max_output_tokens > next.max_output_tokens
                || current.reasoning_capability_known && !next.reasoning_capability_known
                || current.supports_reasoning != next.supports_reasoning
                || current.only_reasoning != next.only_reasoning
                || current.can_disable_thinking && !next.can_disable_thinking
                || current.default_reasoning_effort != next.default_reasoning_effort
                || current
                    .reasoning_efforts
                    .iter()
                    .any(|level| !next.reasoning_efforts.contains(level))
        }) {
            reduced.push(id);
        }
    }
    let report = json!({"available":true, "total":channel.len(), "added":added, "removed":removed, "capabilityDrift":reduced});
    if let Some(rows) = detail["rows"].as_array_mut() {
        for item in rows.iter_mut() {
            if item["id"].as_str().is_some_and(|id| other.contains(id)) {
                item["comparisonChannel"] = json!(true);
            }
        }
        // Never overwrite an authoritative disabled/absent-metadata reason.
        for item in extra {
            if !rows.iter().any(|r| r["id"] == item["id"]) {
                rows.push(item);
            }
        }
    }
    detail["comparison"] = report;
}

fn comparison(
    value: &Value,
    identity: BuddyClientIdentity,
) -> Option<(Vec<String>, BTreeMap<&str, &Value>)> {
    if value
        .get("code")
        .is_some_and(|v| json_i64(Some(v)) != Some(0))
    {
        return None;
    }
    let channels = agents(value, identity).ok()?;
    let mut ids = channels.cli?;
    for id in channels.product {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let entries = value
        .pointer("/data/models")
        .or_else(|| value.get("models"))?
        .as_array()?;
    if entries.len() > MAX_MODEL_CATALOG_ENTRIES {
        return None;
    }
    let mut map = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for entry in entries {
        let id = entry.get("id")?.as_str().filter(|id| valid_id(id))?;
        if !seen.insert(id) {
            return None;
        }
        let obj = entry.as_object()?;
        if bool_field(obj, "disabled").ok()? != Some(true)
            && bool_field(obj, "enable").ok()? != Some(false)
        {
            map.insert(id, entry);
        }
    }
    ids.retain(|id| map.contains_key(id.as_str()));
    Some((ids, map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use CodeBuddySite::{Cn, Intl};
    use ProviderType::{CodeBuddyOAuth, WorkBuddyOAuth};

    #[test]
    fn buddy_new_text_contracts_require_current_cli_grant_and_reasoning() {
        for product in [CodeBuddyOAuth, WorkBuddyOAuth] {
            for (site, models) in [
                (Cn, &["glm-5.3", "glm-5.3-flash", "kimi-k2.8-preview"][..]),
                (Intl, &["glm-5.3-flash", "hy4-preview"][..]),
            ] {
                // CB-N4 still needs a bound-site receipt. Neither the static
                // candidate nor a listing alone satisfies that gate.
                let held = json!({"models":[{"id":"deepseek-v4.1-flash","supportsReasoning":false}],
                    "agents":[{"name":"cli","models":["deepseek-v4.1-flash"]}]});
                let blocked = parse_buddy_preview(&held, product, site).unwrap();
                assert!(blocked.enabled_models.is_empty());
                assert_eq!(
                    blocked.discovery.as_ref().unwrap()["rows"][0]["reason"],
                    "not_reviewed_by_server"
                );
                for &id in models {
                    let mut response = json!({"models":[{"id":id,"supportsToolCall":true,
                        "reasoning":{"defaultEffort":"high","supportedEfforts":["low","high"]}}],
                        "agents":[{"name":"cli","models":[id]}]});
                    let runtime = parse_buddy_model_catalog(&response, product, site).unwrap();
                    assert_eq!(runtime.enabled_models, [id]);
                    assert!(runtime.discovery.is_none());
                    let request = json!({"messages":[{"role":"user","content":"hello"}]});
                    assert_eq!(
                        resolve_codebuddy_model_id(site, "auto", &runtime, &request).unwrap(),
                        id
                    );
                    let body =
                        build_codebuddy_payload(&request, id, &runtime.capabilities[id]).unwrap();
                    assert_eq!(body["model"], id);
                    assert_eq!(body["reasoning_effort"], "high");
                    response["models"][0]["reasoning"] = Value::Null;
                    let runtime = parse_buddy_model_catalog(&response, product, site).unwrap();
                    assert!(resolve_codebuddy_model_id(site, "auto", &runtime, &request).is_err());
                    for agents in [
                        json!([]),
                        json!({"cli":{"models":[]}}),
                        json!([{"name":"workbuddy","models":[id]}]),
                        json!([{"name":"codebuddy","models":[id]}]),
                    ] {
                        response["agents"] = agents;
                        response["models"][0]["supportsReasoning"] = json!(false);
                        assert!(parse_buddy_model_catalog(&response, product, site)
                            .unwrap()
                            .enabled_models
                            .is_empty());
                    }
                    response.as_object_mut().unwrap().remove("agents");
                    assert!(parse_buddy_preview(&response, product, site)
                        .unwrap()
                        .enabled_models
                        .is_empty());
                }
            }
        }
    }

    #[test]
    fn buddy_preview_does_not_publish_comparison_metadata_or_union_channel_grants() {
        for (product, agent) in [(WorkBuddyOAuth, "workbuddy"), (CodeBuddyOAuth, "codebuddy")] {
            let body = json!({"data":{"models":[
                {"id":"hy3","supportsReasoning":false},
                {"id":"glm-5.3","disabled":true},
                {"id":"future","prompt":"secret","name":"Future"},
                {"id":"glm-5.2","supportsToolCall":true},
                {"id":"glm-5.3-flash","reasoning":{"effort":"invalid"}}],
                "agents":{"CLI":{"models":["hy3","glm-5.3","future","hole","glm-5.3-flash"]},
                (agent):{"models":["glm-5.2"]}}}});
            let mut parsed = parse_buddy_preview(&body, product, Cn).unwrap();
            let before = parse_buddy_model_catalog(&body, product, Cn).unwrap();
            assert_eq!(parsed.enabled_models, ["future", "hy3"]);
            let policy = buddy_product_policy(product, Cn).unwrap();
            attach_comparison(
                &mut parsed,
                Some(
                    &json!({"models":[{"id":"glm-5.3","supportsReasoning":false},
                {"id":"glm-5.2"},{"id":"other","prompt":"secret","Uin":"secret","supportsToolCall":true}],
                "agents":[{"name":agent,"models":["glm-5.3","glm-5.2","other"]}]}),
                ),
                policy.client_identity,
            );
            let detail = parsed.discovery.take().unwrap();
            assert_eq!(parsed, before);
            assert!(!detail.to_string().contains("secret"));
            assert_eq!(
                detail["comparison"]["removed"],
                json!(["future", "glm-5.3-flash", "hy3"])
            );
            let rows = detail["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 5);
            let row = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
            assert_eq!(row("glm-5.2")["productChannel"], true);
            assert_eq!(row("glm-5.3")["reason"], "upstream_disabled");
            assert_eq!(row("other")["reason"], "comparison_only");
            assert_eq!(row("hole")["reason"], "missing_metadata");
            assert!(parsed.raw_configs["future"].get("prompt").is_none());
            assert_eq!(row("glm-5.3-flash")["reason"], "unsupported_capability");
        }
    }

    #[test]
    fn buddy_preview_admits_new_cli_ids_and_detects_incompatible_comparisons() {
        let product = CodeBuddyOAuth;
        let body = json!({"models":[{"id":"future","supportsReasoning":false}],"agents":[{"name":"CLI","models":["future"]}]});
        let mut parsed = parse_buddy_preview(&body, product, Intl).unwrap();
        assert_eq!(parsed.enabled_models, ["future"]);
        assert_eq!(parsed.discovery.as_ref().unwrap()["rows"], json!([]));
        assert_eq!(
            parse_buddy_model_catalog(&body, product, Intl)
                .unwrap()
                .enabled_models,
            ["future"]
        );
        for value in [
            json!({"code":1}),
            json!({"models":[{"id":"future"}]}),
            json!({"models":[],"agents":[{"name":"cli","models":null}]}),
        ] {
            attach_comparison(&mut parsed, Some(&value), BuddyClientIdentity::CodeBuddyCli);
            assert_eq!(
                parsed.discovery.as_ref().unwrap()["comparison"]["available"],
                false
            );
        }
    }

    #[test]
    fn buddy_comparison_reports_capability_loss_without_changing_primary() {
        let body = json!({"models":[{"id":"hy3","supportsReasoning":false,"supportsToolCall":true}],
            "agents":[{"name":"cli","models":["hy3"]},{"name":"workbuddy","models":null}]});
        let mut catalog = parse_buddy_preview(&body, WorkBuddyOAuth, Cn).unwrap();
        let other = json!({"models":[{"id":"hy3","supportsReasoning":false}],
            "agents":[{"name":"cli","models":["hy3"]}]});
        attach_comparison(
            &mut catalog,
            Some(&other),
            BuddyClientIdentity::WorkBuddyCli,
        );
        assert_eq!(
            catalog.discovery.as_ref().unwrap()["comparison"]["capabilityDrift"],
            json!(["hy3"])
        );
        assert!(catalog.capabilities["hy3"].supports_tools);
    }

    #[test]
    fn buddy_flat_catalog_effort_is_checked_without_guessing() {
        let parse = |config: Value| {
            parse_buddy_model_catalog(&json!({"models":[config]}), WorkBuddyOAuth, Cn)
        };
        let parsed=parse(json!({"id":"hy3","supportsReasoning":true,"supportedEfforts":["medium","high"],"defaultEffort":"high"})).unwrap();
        assert_eq!(
            parsed.capabilities["hy3"]
                .upstream_default_reasoning_effort()
                .unwrap(),
            Some("high")
        );
        assert!(parse(
            json!({"id":"hy3","defaultEffort":"low","reasoning":{"defaultEffort":"high"}})
        )
        .is_err());
        assert!(
            parse(json!({"id":"hy3","supportedEfforts":["medium","high"]}))
                .unwrap()
                .capabilities["hy3"]
                .upstream_default_reasoning_effort()
                .is_err()
        );
    }
}
