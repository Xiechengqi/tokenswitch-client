use bytes::Bytes;
use serde_json::{json, Map, Value};

use crate::domain::accounts::store::AccountStore;
use crate::domain::kimi_cli::{
    device_identity_from_profile, KIMI_DEFAULT_MODEL, KIMI_HIGHSPEED_MODEL,
};
use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::providers::runtime::{ProviderRuntimePlan, RuntimeAuthRef, RuntimeModelPolicy};

use super::adapters::AdapterRequest;
use super::ProxyError;

mod controls;
mod tool_schema;

pub(super) use controls::SourceControls;

pub const KIMI_MODEL_ALIASES: &[&str] = &[
    "kimi",
    "kimi-code",
    "kimi-for-coding",
    "kimi-for-coding-highspeed",
    "haiku",
    "claude-haiku-4-5",
    "claude-haiku-4-5-20251001",
    "sonnet",
    "claude-sonnet-4-6",
    "claude-sonnet-5",
    "opus",
    "claude-opus-4-7",
    "claude-opus-4-8",
    "claude-opus-5",
    "fable",
    "claude-fable-5",
    "kimi-k3",
    "k3",
];

pub(super) const KIMI_REASONING_UNAVAILABLE: &str = "[reasoning unavailable]";

pub(super) fn is_kimi_reasoning_unavailable(value: &str) -> bool {
    value.trim() == KIMI_REASONING_UNAVAILABLE
}

fn usable_kimi_reasoning(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !is_kimi_reasoning_unavailable(value)).then(|| value.to_string())
}

pub(super) fn finalize_request(
    plan: &ProviderRuntimePlan,
    request: &mut AdapterRequest,
) -> Result<(), ProxyError> {
    finalize_with_models(plan, request, None)
}

pub(super) fn finalize_with_models(
    plan: &ProviderRuntimePlan,
    request: &mut AdapterRequest,
    models: Option<&[super::kimi_runtime::KimiCatalogModel]>,
) -> Result<(), ProxyError> {
    let candidate = match &plan.model_policy {
        RuntimeModelPolicy::Single { upstream_model } => upstream_model.as_str(),
        RuntimeModelPolicy::Passthrough { .. } => request
            .actual_model
            .as_deref()
            .or(request.model.as_deref())
            .or(request.requested_model.as_deref())
            .ok_or_else(|| ProxyError::bad_request("Kimi request is missing model"))?,
    };
    let (model, caps) = if let Some(rows) = models {
        let row = resolve_catalog_row(candidate, rows).ok_or_else(|| ProxyError {
            status: reqwest::StatusCode::FORBIDDEN,
            message: "Kimi model is not enabled in the bound account catalog".into(),
        })?;
        (row.id.as_str(), Some(row.capabilities()))
    } else {
        (resolve_model(candidate)?, None)
    };
    request.body =
        normalize_bound_request(&request.body, model, plan.provider_key.app, caps.as_ref())?;
    let model = model.to_owned();
    request.model = Some(model.clone());
    request.actual_model = Some(model);
    request.actual_model_source = Some(
        if models.is_some() {
            "kimi_account_catalog"
        } else {
            "kimi_offline_shape"
        }
        .to_string(),
    );
    Ok(())
}

pub(super) fn finalize_account_identity(
    plan: &ProviderRuntimePlan,
    accounts: &AccountStore,
    headers: &mut Vec<(String, String)>,
) -> Result<(), ProxyError> {
    let (account_id, expected_generation) = match &plan.auth_ref {
        RuntimeAuthRef::ManagedAccount {
            account_id,
            expected_provider_type: ProviderType::KimiCode,
            auth_identity_generation,
        } => (account_id.as_str(), *auth_identity_generation),
        _ => {
            return Err(ProxyError::bad_request(
                "Kimi Provider must explicitly bind one kimi_code managed account",
            ))
        }
    };
    let account = accounts
        .accounts
        .iter()
        .find(|account| account.id == account_id && account.provider_type == ProviderType::KimiCode)
        .ok_or_else(|| ProxyError::bad_request("bound Kimi account does not exist"))?;
    if account.auth_identity_generation != expected_generation {
        return Err(ProxyError::conflict(
            "bound Kimi account identity changed; rebind the Provider",
        ));
    }
    let identity = device_identity_from_profile(account.profile.as_ref()).ok_or_else(|| {
        ProxyError::bad_request("bound Kimi account is missing its account-scoped device identity")
    })?;
    for (name, value) in identity.headers() {
        replace_header(headers, &name, value);
    }
    Ok(())
}

pub fn supported_models() -> Vec<String> {
    KIMI_MODEL_ALIASES
        .iter()
        .map(|model| (*model).to_string())
        .collect()
}

type CatalogRow = super::kimi_runtime::KimiCatalogModel;

pub(crate) fn resolve_catalog_row<'a>(
    selector: &str,
    rows: &'a [CatalogRow],
) -> Option<&'a CatalogRow> {
    let selector = selector.trim();
    rows.iter().find(|m| m.id == selector).or_else(|| {
        let wire = wire_model(&selector.to_ascii_lowercase())?;
        rows.iter().find(|m| m.id == wire)
    })
}

pub(crate) fn catalog_aliases<'a>(
    models: &'a [CatalogRow],
    policy: &RuntimeModelPolicy,
) -> impl Iterator<Item = (&'a str, &'a CatalogRow)> {
    let fixed = match policy {
        RuntimeModelPolicy::Passthrough { .. } => None,
        RuntimeModelPolicy::Single { upstream_model } => {
            Some(resolve_catalog_row(upstream_model, models))
        }
    };
    // Native IDs win over a colliding alias, including case-sensitive IDs.
    KIMI_MODEL_ALIASES
        .iter()
        .copied()
        .filter_map(move |alias| Some((alias, resolve_catalog_row(alias, models)?)))
        .chain(
            models
                .iter()
                .filter(|row| !KIMI_MODEL_ALIASES.contains(&row.id.as_str()))
                .map(|row| (row.id.as_str(), row)),
        )
        .filter(move |(_, row)| fixed.is_none_or(|m| m.is_some_and(|target| target.id == row.id)))
}

pub(crate) const K3_DEFAULT_EFFORT: &str = "max";

pub(crate) fn wire_model(alias: &str) -> Option<&'static str> {
    match alias {
        "kimi-k3" | "k3" => Some("k3"),
        KIMI_HIGHSPEED_MODEL => Some(KIMI_HIGHSPEED_MODEL),
        candidate if KIMI_MODEL_ALIASES.contains(&candidate) => Some(KIMI_DEFAULT_MODEL),
        _ => None,
    }
}

fn resolve_model(model: &str) -> Result<&str, ProxyError> {
    if !crate::domain::providers::model_catalog::valid_id(model) {
        return Err(ProxyError::bad_request("Invalid Kimi Code model ID"));
    }
    Ok(wire_model(&model.to_ascii_lowercase()).unwrap_or(model))
}

#[cfg(test)]
fn normalize_request(body: &Bytes, model: &str, app: AppKind) -> Result<Bytes, ProxyError> {
    normalize_bound_request(body, model, app, None)
}

fn normalize_bound_request(
    body: &Bytes,
    model: &str,
    app: AppKind,
    caps: Option<&super::kimi_runtime::KimiCapabilities>,
) -> Result<Bytes, ProxyError> {
    let mut value = serde_json::from_slice::<Value>(body)
        .map_err(|error| ProxyError::bad_request(format!("invalid Kimi request JSON: {error}")))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| ProxyError::bad_request("Kimi request body must be an object"))?;
    object.insert("model".to_string(), Value::String(model.to_string()));
    let controls = SourceControls::from_object(app, object)?;
    let mut requested = controls.thinking;
    if let Some(caps) = caps {
        if controls
            .output_limit
            .zip(caps.max_output_tokens)
            .is_some_and(|(request, cap)| request > cap)
        {
            return Err(ProxyError::bad_request(
                "output token limit exceeds the bound Kimi model maximum",
            ));
        }
        if requested == RequestedThinking::Unspecified {
            if caps.supports_reasoning == Some(false) {
                requested = RequestedThinking::Disabled;
            } else if model == "k3" || caps.can_disable_thinking == Some(false) {
                requested = RequestedThinking::Enabled(None);
            }
        }
        if requested == RequestedThinking::Disabled && caps.can_disable_thinking == Some(false) {
            return Err(ProxyError::bad_request(
                "bound Kimi model requires thinking",
            ));
        }
        if requested == RequestedThinking::Enabled(None) {
            if let Some(effort) = caps.default_reasoning_effort {
                requested = RequestedThinking::Enabled(Some(effort.to_owned()));
            } else if caps.reasoning_efforts.is_some() {
                return Err(ProxyError::bad_request(
                    "select an available Kimi reasoning effort explicitly",
                ));
            }
        }
    }
    match app {
        AppKind::Claude => normalize_anthropic_request(object, model, requested)?,
        AppKind::Codex | AppKind::Gemini => {
            normalize_chat_request(object, model, requested)?;
            tool_schema::normalize_chat_tools(object)?;
        }
    }
    if let Some(caps) = caps {
        check_catalog_capabilities(&value, caps)?;
    }
    serde_json::to_vec(&value)
        .map(Bytes::from)
        .map_err(|error| ProxyError::bad_request(format!("encode Kimi request: {error}")))
}

fn check_catalog_capabilities(
    body: &Value,
    caps: &super::kimi_runtime::KimiCapabilities,
) -> Result<(), ProxyError> {
    let nonempty = |v: &Value| v.as_array().is_some_and(|items| !items.is_empty());
    let messages = body["messages"].as_array().into_iter().flatten();
    let parts = messages
        .clone()
        .flat_map(|m| m["content"].as_array().into_iter().flatten());
    if caps.supports_tools == Some(false)
        && (nonempty(&body["tools"])
            || messages
                .clone()
                .any(|m| nonempty(&m["tool_calls"]) || m["role"] == "tool")
            || parts
                .clone()
                .any(|part| matches!(part["type"].as_str(), Some("tool_use" | "tool_result"))))
    {
        return Err(ProxyError::bad_request(
            "bound Kimi model explicitly disallows tool use",
        ));
    }
    let image = |part: &Value| {
        matches!(
            part["type"].as_str(),
            Some("image" | "image_url" | "input_image")
        )
    };
    if caps
        .input_modalities
        .as_ref()
        .is_some_and(|v| !v.iter().any(|s| s == "image"))
        && parts.clone().any(|p| {
            image(p)
                || (p["type"] == "tool_result"
                    && p["content"].as_array().is_some_and(|v| v.iter().any(image)))
        })
    {
        return Err(ProxyError::bad_request(
            "bound Kimi model explicitly disallows image input",
        ));
    }
    if body["thinking"]["type"] == "enabled" {
        if caps.supports_reasoning == Some(false) {
            return Err(ProxyError::bad_request(
                "bound Kimi model explicitly disallows reasoning",
            ));
        }
        let effort = body
            .pointer("/thinking/effort")
            .or_else(|| body.pointer("/output_config/effort"))
            .and_then(Value::as_str);
        if caps
            .reasoning_efforts
            .as_ref()
            .is_some_and(|v| v.is_empty() || effort.is_some_and(|e| !v.iter().any(|s| s == e)))
        {
            return Err(ProxyError::bad_request("reasoning effort is unavailable for the bound Kimi model; select a listed effort or disable thinking"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RequestedThinking {
    Unspecified,
    Disabled,
    Enabled(Option<String>),
}

pub(super) fn requested_effort_for_diagnostics(
    plan: &ProviderRuntimePlan,
    body: &[u8],
) -> Option<String> {
    let mut input = controls::diagnostic_fields(body)?;
    if let RuntimeModelPolicy::Single { upstream_model } = &plan.model_policy {
        input.insert("model".into(), Value::String(upstream_model.clone()));
    }
    SourceControls::from_object(plan.provider_key.app, &input)
        .ok()?
        .diagnostic_effort()
        .map(str::to_string)
}

pub(super) fn wire_effort_for_diagnostics(app: AppKind, body: &[u8]) -> Option<String> {
    let wire = Value::Object(controls::diagnostic_fields(body)?);
    match wire.pointer("/thinking/type").and_then(Value::as_str)? {
        "disabled" => Some("none".into()),
        "enabled" => {
            let effort = if app == AppKind::Claude {
                wire.pointer("/output_config/effort")
            } else {
                wire.pointer("/thinking/effort")
            };
            match effort {
                None => Some("enabled".into()),
                Some(value) => {
                    let effort = value.as_str()?;
                    matches!(
                        effort,
                        "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
                    .then(|| effort.to_string())
                }
            }
        }
        _ => None,
    }
}

fn canonical_effort(model: &str, effort: Option<&str>) -> Result<Option<String>, ProxyError> {
    if model != "k3" {
        return Ok(effort.map(str::to_string));
    }
    let effort = effort
        .unwrap_or(K3_DEFAULT_EFFORT)
        .trim()
        .to_ascii_lowercase();
    let canonical = match effort.as_str() {
        "minimal" | "low" => "low",
        "medium" | "high" => "high",
        "xhigh" | "max" => "max",
        _ => {
            return Err(ProxyError::bad_request(format!(
                "unsupported Kimi K3 reasoning effort {effort:?}; use low, high, or max"
            )))
        }
    };
    Ok(Some(canonical.to_string()))
}

fn normalize_chat_request(
    body: &mut Map<String, Value>,
    model: &str,
    requested: RequestedThinking,
) -> Result<(), ProxyError> {
    if !body.contains_key("max_completion_tokens") {
        if let Some(max_tokens) = body.get("max_tokens").cloned() {
            body.insert("max_completion_tokens".to_string(), max_tokens);
        }
    }
    body.remove("max_tokens");

    body.remove("reasoning_effort");
    body.remove("reasoning");
    body.remove("output_config");
    match requested {
        RequestedThinking::Disabled => {
            let thinking = object_field(body, "thinking");
            thinking.insert("type".to_string(), json!("disabled"));
            thinking.remove("effort");
        }
        RequestedThinking::Enabled(effort) => {
            let effort = canonical_effort(model, effort.as_deref())?;
            let thinking = object_field(body, "thinking");
            thinking.insert("type".to_string(), json!("enabled"));
            if let Some(effort) = effort {
                thinking.insert("effort".to_string(), Value::String(effort));
            } else {
                thinking.remove("effort");
            }
            thinking.insert("keep".to_string(), json!("all"));
            backfill_chat_reasoning(body);
        }
        RequestedThinking::Unspecified if model == "k3" => {
            let thinking = object_field(body, "thinking");
            thinking.insert("type".to_string(), json!("enabled"));
            thinking.insert("effort".to_string(), json!(K3_DEFAULT_EFFORT));
            thinking.insert("keep".to_string(), json!("all"));
            backfill_chat_reasoning(body);
        }
        RequestedThinking::Unspecified => {
            if body
                .get("thinking")
                .and_then(Value::as_object)
                .and_then(|thinking| thinking.get("type"))
                .and_then(Value::as_str)
                .is_some_and(|kind| !kind.eq_ignore_ascii_case("disabled"))
            {
                object_field(body, "thinking").insert("keep".to_string(), json!("all"));
                backfill_chat_reasoning(body);
            }
        }
    }
    Ok(())
}

fn normalize_anthropic_request(
    body: &mut Map<String, Value>,
    model: &str,
    requested: RequestedThinking,
) -> Result<(), ProxyError> {
    body.remove("reasoning_effort");
    body.remove("reasoning");
    match requested {
        RequestedThinking::Disabled => {
            let thinking = object_field(body, "thinking");
            thinking.insert("type".to_string(), json!("disabled"));
            thinking.remove("effort");
            thinking.remove("budget_tokens");
            body.remove("output_config");
            remove_clear_thinking_edit(body);
        }
        RequestedThinking::Enabled(effort) => {
            let effort = canonical_effort(model, effort.as_deref())?;
            let thinking = object_field(body, "thinking");
            thinking.insert("type".to_string(), json!("enabled"));
            thinking.remove("effort");
            thinking.remove("budget_tokens");
            match effort {
                Some(effort) => {
                    object_field(body, "output_config")
                        .insert("effort".to_string(), Value::String(effort));
                }
                None => {
                    body.remove("output_config");
                }
            }
            add_clear_thinking_edit(body);
        }
        RequestedThinking::Unspecified if model == "k3" => {
            object_field(body, "thinking").insert("type".to_string(), json!("enabled"));
            object_field(body, "output_config")
                .insert("effort".to_string(), json!(K3_DEFAULT_EFFORT));
            add_clear_thinking_edit(body);
        }
        RequestedThinking::Unspecified => {
            let kind = body
                .get("thinking")
                .and_then(Value::as_object)
                .and_then(|thinking| thinking.get("type"))
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase);
            match kind.as_deref() {
                Some("adaptive" | "auto") => {
                    object_field(body, "thinking").insert("type".to_string(), json!("enabled"));
                    add_clear_thinking_edit(body);
                }
                Some("enabled") => add_clear_thinking_edit(body),
                Some("disabled") => remove_clear_thinking_edit(body),
                _ => {}
            }
        }
    }
    Ok(())
}

fn object_field<'a>(body: &'a mut Map<String, Value>, field: &str) -> &'a mut Map<String, Value> {
    if !body.get(field).is_some_and(Value::is_object) {
        body.insert(field.to_string(), Value::Object(Map::new()));
    }
    body.get_mut(field)
        .and_then(Value::as_object_mut)
        .expect("object field was initialized")
}

fn add_clear_thinking_edit(body: &mut Map<String, Value>) {
    let context = object_field(body, "context_management");
    let mut edits = context
        .remove("edits")
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    edits
        .retain(|edit| edit.get("type").and_then(Value::as_str) != Some("clear_thinking_20251015"));
    edits.insert(0, json!({"type": "clear_thinking_20251015", "keep": "all"}));
    context.insert("edits".to_string(), Value::Array(edits));
}

fn remove_clear_thinking_edit(body: &mut Map<String, Value>) {
    let Some(context) = body
        .get_mut("context_management")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let Some(edits) = context.get_mut("edits").and_then(Value::as_array_mut) else {
        return;
    };
    edits
        .retain(|edit| edit.get("type").and_then(Value::as_str) != Some("clear_thinking_20251015"));
}

fn backfill_chat_reasoning(body: &mut Map<String, Value>) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    // Only adjacent assistant fragments can belong to the same generation.
    // Never learn a reasoning value from a fallback we inserted ourselves.
    let mut latest = None::<std::sync::Arc<str>>;
    let mut by_call = std::collections::HashMap::<String, Option<std::sync::Arc<str>>>::new();
    for message in messages {
        if message["role"] != "assistant" {
            latest = None;
            by_call.clear();
            continue;
        }
        let calls = message["tool_calls"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let ids = calls
            .iter()
            .filter_map(|c| c["id"].as_str().filter(|id| !id.is_empty()));
        if let Some(reasoning) = message["reasoning_content"]
            .as_str()
            .and_then(usable_kimi_reasoning)
        {
            let reasoning = std::sync::Arc::<str>::from(reasoning);
            for id in ids {
                by_call
                    .entry(id.to_owned())
                    .and_modify(|prev| {
                        if prev.as_ref() != Some(&reasoning) {
                            *prev = None;
                        }
                    })
                    .or_insert_with(|| Some(reasoning.clone()));
            }
            latest = Some(reasoning);
            continue;
        }
        if calls.is_empty() {
            continue;
        }
        // A parallel group can use a replay only when all matched calls agree.
        // Retain the adjacent-fragment fallback for a group with all new IDs.
        let mut matches = ids.filter_map(|id| by_call.get(id));
        let prior = match matches.next() {
            Some(first) => {
                let mut matched = 1;
                let agree = matches.all(|v| {
                    matched += 1;
                    v == first
                });
                if agree && matched == calls.len() {
                    first.as_deref()
                } else {
                    None
                }
            }
            None => latest.as_deref(),
        };
        let fallback = prior
            .map(str::to_owned)
            .or_else(|| message.as_object().and_then(visible_message_text))
            .unwrap_or_else(|| KIMI_REASONING_UNAVAILABLE.to_string());
        message["reasoning_content"] = Value::String(fallback);
    }
}

fn visible_message_text(message: &Map<String, Value>) -> Option<String> {
    match message.get("content")? {
        Value::String(text) => non_empty(text),
        Value::Array(parts) => {
            let text = parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            non_empty(&text)
        }
        _ => None,
    }
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn replace_header(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    headers.retain(|(candidate, _)| !candidate.eq_ignore_ascii_case(name));
    headers.push((name.to_string(), value));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::domain::providers::model::AppKind;
    use crate::domain::providers::registry::{
        DriverId, OutboundIdentityPolicy, ProfileId, ProviderKey, UpstreamProtocol,
    };
    use crate::domain::providers::runtime::{RuntimeConfigurationState, RuntimeTransportPolicy};

    pub(super) fn plan_for(app: AppKind, policy: RuntimeModelPolicy) -> ProviderRuntimePlan {
        ProviderRuntimePlan {
            provider_key: ProviderKey::new(app, "kimi").unwrap(),
            provider_revision: 1,
            profile_id: ProfileId::parse("claude.kimi_code").unwrap(),
            profile_schema_revision: 1,
            driver_id: DriverId::parse("oauth.kimi_code").unwrap(),
            driver_contract_revision: 1,
            endpoint: crate::domain::kimi_cli::KIMI_API_BASE_URL.to_string(),
            upstream_protocol: UpstreamProtocol::Special,
            outbound_identity_policy: OutboundIdentityPolicy::ServerIdentity,
            reasoning_policy: None,
            auth_ref: RuntimeAuthRef::Missing,
            model_policy: policy,
            coding_plan: None,
            test_model: None,
            probe_policy_fingerprint: "fixture".to_string(),
            aws_region: None,
            media_policy: None,
            transport_policy: RuntimeTransportPolicy::default(),
            extra_headers: Vec::new(),
            driver_options: BTreeMap::new(),
            configuration_state: RuntimeConfigurationState::Ready,
            warnings: Vec::new(),
            runtime_fingerprint: "fixture".to_string(),
        }
    }

    fn plan(policy: RuntimeModelPolicy) -> ProviderRuntimePlan {
        plan_for(AppKind::Codex, policy)
    }

    #[test]
    fn kimi_k3_catalog_modes_limits_and_efforts_constrain_both_protocols() {
        for app in [AppKind::Codex, AppKind::Claude] {
            let run = |raw: Value, request: Value| {
                let caps = CatalogRow {
                    id: "k3".into(),
                    raw,
                }
                .capabilities();
                normalize_bound_request(&Bytes::from(request.to_string()), "k3", app, Some(&caps))
                    .map(|bytes| wire_effort_for_diagnostics(app, &bytes))
            };
            let none = json!({"reasoning":{"type":"none"},"supports_reasoning":true});
            assert_eq!(
                run(none.clone(), json!({})).unwrap().as_deref(),
                Some("none")
            );
            assert!(run(none, json!({"reasoning_effort":"high"})).is_err());
            let only = json!({"reasoning":{"type":"only","effort":{"valid":["high","low"]}},
                "supports_thinking_type":"both","support_efforts":["low"],"default_effort":"low",
                "max_output_tokens":128,"limit":{"output":8192}});
            assert!(run(only.clone(), json!({"thinking":{"type":"disabled"}})).is_err());
            assert!(run(only.clone(), json!({"reasoning_effort":"high"})).is_err());
            assert_eq!(
                run(only.clone(), json!({"max_tokens":128}))
                    .unwrap()
                    .as_deref(),
                Some("low")
            );
            for invalid in [
                json!({"max_tokens":129}),
                json!({"max_output_tokens":2048}),
                json!({"max_tokens":128,"max_completion_tokens":127}),
            ] {
                assert!(run(only.clone(), invalid).is_err());
            }
            let no_default =
                json!({"supports_thinking_type":"both","support_efforts":["low","high"]});
            assert!(run(no_default.clone(), json!({})).is_err());
            assert_eq!(
                run(no_default, json!({"reasoning_effort":"low"}))
                    .unwrap()
                    .as_deref(),
                Some("low")
            );
        }
    }

    #[test]
    fn kimi_bound_requests_use_the_selected_rows_declarations() {
        let row = CatalogRow {
            id: "k3".into(),
            raw: json!({"supports_tools":true,"supports_tool_use":false,
            "supports_image_in":false, "modalities":{"input":["image","text"]},
            "think_efforts":{"valid_efforts":["high"],"default_effort":"high"}}),
        };
        let caps = row.capabilities();
        assert_eq!(caps.default_reasoning_effort, Some("high"));
        assert_eq!(
            caps.upstream_default_reasoning_effort.as_deref(),
            Some("high")
        );
        for app in [AppKind::Codex, AppKind::Claude] {
            let normalize = |v: Value| {
                normalize_bound_request(&Bytes::from(v.to_string()), "k3", app, Some(&caps))
            };
            assert_eq!(
                wire_effort_for_diagnostics(app, &normalize(json!({"messages":[]})).unwrap())
                    .as_deref(),
                Some("high")
            );
            normalize(json!({"messages":[],"reasoning_effort":"high"})).unwrap();
            normalize(json!({"messages":[],"thinking":{"type":"disabled"}})).unwrap();
            let image = json!({"type":"image","source":{}});
            assert!(
                normalize(json!({"messages":[{"role":"user","content":[image]}]}))
                    .unwrap_err()
                    .message
                    .contains("image")
            );
            assert!(
                normalize(json!({"messages":[{"role":"tool","content":"x"}]}))
                    .unwrap_err()
                    .message
                    .contains("tool")
            );
            let unknown = CatalogRow {
                id: "k3".into(),
                raw: json!({}),
            }
            .capabilities();
            normalize_bound_request(
                &Bytes::from_static(br#"{"messages":[]}"#),
                "k3",
                app,
                Some(&unknown),
            )
            .unwrap();
        }
    }

    #[test]
    fn fixed_catalog_aliases_expose_only_the_selected_wire_model() {
        let catalog = super::super::kimi_runtime::parse_kimi_models(&serde_json::json!({
            "data": [{"id": "k3", "context_length": 1048576}, {"id": "kimi-for-coding"}]
        }))
        .unwrap();
        for selector in ["Kimi-K3", "sonnet", "kimi-for-coding-highspeed", "unknown"] {
            let policy = RuntimeModelPolicy::Single {
                upstream_model: selector.into(),
            };
            let aliases: Vec<_> = catalog_aliases(&catalog.models, &policy).collect();
            match selector {
                "Kimi-K3" => {
                    assert_eq!(
                        aliases.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
                        ["kimi-k3", "k3"]
                    );
                    assert!(aliases
                        .iter()
                        .all(|(_, row)| row.raw["context_length"] == 1048576));
                }
                "sonnet" => {
                    assert!(aliases.iter().any(|(name, _)| *name == "sonnet"));
                    assert!(aliases.iter().all(|(_, row)| row.id == "kimi-for-coding"));
                }
                _ => assert!(aliases.is_empty()),
            }
        }
    }

    #[test]
    fn passthrough_alias_is_normalized_but_live_catalog_is_required_for_network() {
        let mut request = AdapterRequest {
            body: Bytes::from_static(br#"{"model":"sonnet","messages":[]}"#),
            upstream_endpoint: None,
            upstream_headers: Vec::new(),
            model: Some("sonnet".to_string()),
            requested_model: Some("sonnet".to_string()),
            actual_model: Some("sonnet".to_string()),
            actual_model_source: None,
            gemini_action: None,
            stream_requested: false,
            upstream_stream_requested: false,
            downstream_include_usage: false,
            custom_tool_names: Default::default(),
            responses_tool_context: Default::default(),
            claude_tool_name_map: Default::default(),
        };
        finalize_request(
            &plan(RuntimeModelPolicy::Passthrough {
                request_filter: None,
            }),
            &mut request,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap()["model"],
            json!(KIMI_DEFAULT_MODEL)
        );

        request.model = Some("unknown".to_string());
        request.actual_model = Some("unknown".to_string());
        let policy = plan(RuntimeModelPolicy::Passthrough {
            request_filter: None,
        });
        finalize_request(&policy, &mut request).unwrap();
        assert_eq!(request.actual_model.as_deref(), Some("unknown"));
        assert!(finalize_with_models(&policy, &mut request, Some(&[])).is_err());
        let live = [CatalogRow {
            id: "unknown".into(),
            raw: json!({}),
        }];
        finalize_with_models(&policy, &mut request, Some(&live)).unwrap();
        assert_eq!(
            request.actual_model_source.as_deref(),
            Some("kimi_account_catalog")
        );

        request.model = Some("kimi-k3".to_string());
        request.actual_model = Some("kimi-k3".to_string());
        finalize_request(
            &plan(RuntimeModelPolicy::Passthrough {
                request_filter: None,
            }),
            &mut request,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap()["model"],
            json!("k3")
        );
    }

    #[test]
    fn k3_chat_normalizes_effort_tokens_and_tool_history() {
        let mut request = AdapterRequest {
            body: Bytes::from_static(
                br#"{
                    "model":"k3",
                    "max_tokens":4096,
                    "reasoning":{"effort":"xhigh","summary":"keep"},
                    "thinking":{"vendor":"keep"},
                    "messages":[
                        {"role":"assistant","content":"first","reasoning_content":"signed prior","tool_calls":[{"id":"one"}]},
                        {"role":"assistant","content":"second","tool_calls":[{"id":"two"}]}
                    ]
                }"#,
            ),
            upstream_endpoint: None,
            upstream_headers: Vec::new(),
            model: Some("k3".to_string()),
            requested_model: Some("k3".to_string()),
            actual_model: Some("k3".to_string()),
            actual_model_source: None,
            gemini_action: None,
            stream_requested: false,
            upstream_stream_requested: false,
            downstream_include_usage: false,
            custom_tool_names: Default::default(),
            responses_tool_context: Default::default(),
            claude_tool_name_map: Default::default(),
        };

        finalize_request(
            &plan(RuntimeModelPolicy::Passthrough {
                request_filter: None,
            }),
            &mut request,
        )
        .unwrap();
        let body = serde_json::from_slice::<Value>(&request.body).unwrap();
        assert_eq!(body["max_completion_tokens"], json!(4096));
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("reasoning").is_none());
        assert_eq!(body["thinking"]["type"], json!("enabled"));
        assert_eq!(body["thinking"]["effort"], json!("max"));
        assert_eq!(body["thinking"]["keep"], json!("all"));
        assert_eq!(body["thinking"]["vendor"], json!("keep"));
        assert_eq!(
            body["messages"][0]["reasoning_content"],
            json!("signed prior")
        );
        assert_eq!(
            body["messages"][1]["reasoning_content"],
            json!("signed prior")
        );
    }

    #[test]
    fn k3_chat_scopes_reasoning_to_the_assistant_group_and_matching_calls() {
        for role in ["user", "system", "developer", "tool"] {
            let mut body = json!({"messages":[
                {"role":"assistant","reasoning_content":"one","tool_calls":[{"id":"a"}]},
                {"role":"assistant","reasoning_content":"two","tool_calls":[{"id":"b"}]},
                {"role":"assistant","tool_calls":[{"id":"a"}]},
                {"role":"assistant","tool_calls":[{"id":"b"},{"id":"a"}]},
                {"role":role,"content":"boundary"},
                {"role":"assistant","tool_calls":[{"id":"a"}]},
                {"role":"assistant","reasoning_content":"new","tool_calls":[{"id":"a"}]},
                {"role":"assistant","tool_calls":[{"id":"a"}]},
                {"role":"assistant","content":"plain"},
                {"role":"assistant","content":"mixed","tool_calls":[{"id":"a"},{"id":"unseen"}]}
            ]});
            backfill_chat_reasoning(body.as_object_mut().unwrap());
            let rows = &body["messages"];
            assert_eq!(rows[2]["reasoning_content"], "one");
            assert_eq!(rows[3]["reasoning_content"], KIMI_REASONING_UNAVAILABLE);
            assert_eq!(rows[5]["reasoning_content"], KIMI_REASONING_UNAVAILABLE);
            assert_eq!(rows[6]["reasoning_content"], "new");
            assert_eq!(rows[7]["reasoning_content"], "new");
            assert!(rows[8].get("reasoning_content").is_none());
            assert_eq!(rows[9]["reasoning_content"], "mixed");
        }
    }

    #[test]
    fn k3_chat_never_reuses_unavailable_reasoning_as_authentic_history() {
        let mut body = json!({
            "messages": [
                {"role":"assistant","reasoning_content":"authentic prior"},
                {"role":"assistant","reasoning_content":" [reasoning unavailable] "},
                {"role":"assistant","reasoning_content":"[reasoning unavailable]","tool_calls":[{"id":"one"}]},
                {"role":"assistant","content":"visible fallback","reasoning_content":"[reasoning unavailable]","tool_calls":[{"id":"two"}]}
            ]
        });
        backfill_chat_reasoning(body.as_object_mut().unwrap());

        assert_eq!(
            body["messages"][1]["reasoning_content"],
            " [reasoning unavailable] "
        );
        assert_eq!(body["messages"][2]["reasoning_content"], "authentic prior");
        assert_eq!(body["messages"][3]["reasoning_content"], "authentic prior");

        let mut no_prior = json!({
            "messages": [{
                "role":"assistant",
                "content":"visible fallback",
                "reasoning_content":"[reasoning unavailable]",
                "tool_calls":[{"id":"three"}]
            }]
        });
        backfill_chat_reasoning(no_prior.as_object_mut().unwrap());
        assert_eq!(
            no_prior["messages"][0]["reasoning_content"],
            "visible fallback"
        );
    }

    #[test]
    fn k3_defaults_to_max_and_rejects_unknown_effort() {
        let mut request = AdapterRequest {
            body: Bytes::from_static(br#"{"model":"k3","messages":[]}"#),
            upstream_endpoint: None,
            upstream_headers: Vec::new(),
            model: Some("k3".to_string()),
            requested_model: Some("k3".to_string()),
            actual_model: Some("k3".to_string()),
            actual_model_source: None,
            gemini_action: None,
            stream_requested: false,
            upstream_stream_requested: false,
            downstream_include_usage: false,
            custom_tool_names: Default::default(),
            responses_tool_context: Default::default(),
            claude_tool_name_map: Default::default(),
        };
        finalize_request(
            &plan(RuntimeModelPolicy::Passthrough {
                request_filter: None,
            }),
            &mut request,
        )
        .unwrap();
        let body = serde_json::from_slice::<Value>(&request.body).unwrap();
        assert_eq!(body["thinking"]["effort"], json!("max"));

        request.body =
            Bytes::from_static(br#"{"model":"k3","reasoning_effort":"ultra","messages":[]}"#);
        request.model = Some("k3".to_string());
        request.actual_model = Some("k3".to_string());
        let error = finalize_request(
            &plan(RuntimeModelPolicy::Passthrough {
                request_filter: None,
            }),
            &mut request,
        )
        .unwrap_err();
        assert_eq!(error.status, reqwest::StatusCode::BAD_REQUEST);
        assert!(error.message.contains("low, high, or max"));
    }

    #[test]
    fn anthropic_thinking_preserves_caller_context_and_disabling_removes_only_owned_edit() {
        let mut request = AdapterRequest {
            body: Bytes::from_static(
                br#"{
                    "model":"k3",
                    "thinking":{"type":"enabled","vendor":"keep"},
                    "output_config":{"effort":"max","vendor":"keep"},
                    "context_management":{"vendor":"keep","edits":[
                        {"type":"caller_edit","value":1},
                        {"type":"clear_thinking_20251015","keep":"last"}
                    ]},
                    "messages":[]
                }"#,
            ),
            upstream_endpoint: None,
            upstream_headers: Vec::new(),
            model: Some("k3".to_string()),
            requested_model: Some("k3".to_string()),
            actual_model: Some("k3".to_string()),
            actual_model_source: None,
            gemini_action: None,
            stream_requested: false,
            upstream_stream_requested: false,
            downstream_include_usage: false,
            custom_tool_names: Default::default(),
            responses_tool_context: Default::default(),
            claude_tool_name_map: Default::default(),
        };
        let claude_plan = plan_for(
            AppKind::Claude,
            RuntimeModelPolicy::Passthrough {
                request_filter: None,
            },
        );
        finalize_request(&claude_plan, &mut request).unwrap();
        let body = serde_json::from_slice::<Value>(&request.body).unwrap();
        assert_eq!(body["thinking"], json!({"type":"enabled","vendor":"keep"}));
        assert_eq!(
            body["output_config"],
            json!({"vendor":"keep","effort":"max"})
        );
        assert_eq!(body["context_management"]["vendor"], json!("keep"));
        assert_eq!(
            body["context_management"]["edits"],
            json!([
                {"type":"clear_thinking_20251015","keep":"all"},
                {"type":"caller_edit","value":1}
            ])
        );

        request.body = Bytes::from_static(
            br#"{
                "model":"k3",
                "thinking":{"type":"disabled"},
                "context_management":{"vendor":"keep","edits":[
                    {"type":"caller_edit"},
                    {"type":"clear_thinking_20251015","keep":"all"}
                ]},
                "messages":[]
            }"#,
        );
        finalize_request(&claude_plan, &mut request).unwrap();
        let body = serde_json::from_slice::<Value>(&request.body).unwrap();
        assert_eq!(body["thinking"], json!({"type":"disabled"}));
        assert_eq!(body["context_management"]["vendor"], json!("keep"));
        assert_eq!(
            body["context_management"]["edits"],
            json!([{"type":"caller_edit"}])
        );
    }
}

#[cfg(test)]
mod r5_schema_regression_tests {
    use super::*;
    include!("kimi/r5_schema_tests.rs");
}
