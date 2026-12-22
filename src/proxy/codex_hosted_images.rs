use std::io::Read;

use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use serde_json::{json, Value};

use crate::domain::accounts::capability_evidence::AccountCapabilityObservationState as Observation;
use crate::domain::accounts::store::AccountStore;
use crate::domain::providers::share_operations::{CodexImageOperation, CodexImageScope};
use crate::domain::sharing::capability_intent::declared_tools;
use crate::domain::usage::store::UsageLogContext;
use crate::domain::usage::value_pricing::codex_tools;
use crate::state::ServerState;

use super::provider_ops::ProviderExecution;
use super::{remote_image, ProxyError};

pub(super) fn now_ms() -> i64 {
    crate::infra::time::now_ms().min(i64::MAX as u128) as i64
}

pub(super) const MAX_ENCODED_IMAGE_OUTPUT_BYTES: usize =
    remote_image::MAX_CODEX_IMAGES_TOTAL_BYTES.div_ceil(3) * 4;

pub(super) fn is_tool(tool: &Value) -> bool {
    matches!(
        tool.get("type").and_then(Value::as_str),
        Some("image_generation" | "image_gen")
    )
}

fn has_image_tool(body: &Value) -> bool {
    declared_tools(body).any(|tool| {
        is_tool(tool)
            || (tool["type"] == "function" && tool["name"] == "image_gen.imagegen")
            || (tool["type"] == "namespace"
                && tool["name"] == "image_gen"
                && tool
                    .get("tools")
                    .and_then(Value::as_array)
                    .is_some_and(|tools| {
                        tools
                            .iter()
                            .any(|entry| entry["type"] == "function" && entry["name"] == "imagegen")
                    }))
    })
}

fn is_choice(choice: &Value) -> bool {
    is_tool(choice) || matches!(choice.as_str(), Some("image_generation" | "image_gen"))
}

fn allowed_tools(choice: &Value) -> Option<&Vec<Value>> {
    (choice.get("type").and_then(Value::as_str) == Some("allowed_tools"))
        .then(|| choice.get("tools")?.as_array())
        .flatten()
}

pub(super) fn requested(body: &Value) -> bool {
    let choice = &body["tool_choice"];
    if let Some(allowed) = allowed_tools(choice) {
        return allowed.iter().any(is_tool);
    }
    if is_choice(choice) {
        return true;
    }
    !matches!(
        choice.get("type").and_then(Value::as_str),
        Some("function" | "custom")
    ) && choice.as_str() != Some("none")
        && declared_tools(body).any(is_tool)
}

pub(super) fn scope(
    execution: &ProviderExecution,
    accounts: &AccountStore,
    body: &Value,
    operation: CodexImageOperation,
) -> Option<CodexImageScope> {
    if !requested(body) {
        return None;
    }
    let model = body.get("model")?.as_str()?;
    let mut tools = declared_tools(body).filter(|tool| is_tool(tool));
    let tool = tools.next()?;
    if tools.next().is_some() {
        return None;
    }
    let image_model = tool
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let action = tool.get("action").and_then(Value::as_str).unwrap_or("auto");
    // Even the standard route can reject a tool with a different effort.
    let intent = super::codex_request_policy::extract_intent(body);
    let effort = intent
        .requested_reasoning_effort
        .as_deref()
        .unwrap_or_default();
    CodexImageScope::new(
        &execution.plan,
        accounts,
        operation,
        &[model, image_model, action, effort],
    )
}

pub(super) fn enforce_access(
    scope: Option<&CodexImageScope>,
    accounts: &AccountStore,
    now: i64,
) -> Result<(), ProxyError> {
    if scope.and_then(|scope| scope.observed(accounts, now)) == Some(Observation::Unsupported) {
        return Err(ProxyError {
            status: axum::http::StatusCode::FORBIDDEN,
            message:
                "image_generation is unavailable on the bound Codex workspace for this operation"
                    .into(),
        });
    }
    Ok(())
}

pub(super) fn access_denied(status: axum::http::StatusCode, bytes: &[u8]) -> bool {
    if status != axum::http::StatusCode::FORBIDDEN {
        return false;
    }
    serde_json::from_slice::<Value>(bytes).is_ok_and(|body| {
        body.pointer("/error/code").and_then(Value::as_str) == Some("permission_denied")
            && body.pointer("/error/param").and_then(Value::as_str) == Some("image_generation")
    })
}

pub(super) async fn record(
    state: &ServerState,
    scope: Option<CodexImageScope>,
    observation: Observation,
) {
    if let Some(scope) = scope {
        if let Err(error) = state
            .record_codex_image_observation(scope, observation)
            .await
        {
            tracing::warn!(%error, "could not persist Codex image capability evidence");
        }
    }
}

pub(super) fn observed_output(value: &Value) -> bool {
    let completed_image = |item: &Value| {
        is_result(item)
            && completed_result(item).is_some_and(|data| {
                image_mime(data, item.get("output_format").and_then(Value::as_str)).is_ok()
            })
    };
    if value["type"] == "response.output_item.done" {
        return value.get("item").is_some_and(completed_image);
    }
    value
        .get("response")
        .unwrap_or(value)
        .get("output")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(completed_image))
}

/// Retain only the controls changed by automatic injection. A pre-send WS
/// fallback must assess the original request against the HTTP tariff/evidence.
#[derive(Debug, Clone)]
pub(super) struct AutoImagePatch {
    had_tools: bool,
    had_parallel: bool,
    limit: Option<Value>,
}

impl AutoImagePatch {
    pub(super) fn restore(&self, body: &mut Value) {
        if let Some(obj) = body.as_object_mut() {
            if self.had_tools {
                if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    tools.pop();
                }
            } else {
                obj.remove("tools");
            }
            if !self.had_parallel {
                obj.remove("parallel_tool_calls");
            }
            if let Some(value) = &self.limit {
                obj.insert("max_tool_calls".into(), value.clone());
            } else {
                obj.remove("max_tool_calls");
            }
        }
    }
}

/// No reservation or retry. Only change the outgoing tool list after checking
/// the actual driver, account, grant, transport and bounded billing shape.
pub(super) async fn auto_inject(
    state: &ServerState,
    execution: &ProviderExecution,
    accounts: &AccountStore,
    context: &UsageLogContext,
    body: &mut Value,
    operation: CodexImageOperation,
) -> Result<(CodexImageScope, AutoImagePatch), &'static str> {
    let surface = match operation {
        CodexImageOperation::HostedHttp => "http",
        CodexImageOperation::HostedWebSocket => "ws",
        _ => return Err("unsupported_transport"),
    };
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .ok_or("unsupported_model")?;
    if body
        .get("tool_choice")
        .is_some_and(|v| v.as_str() != Some("auto"))
        || body
            .get("max_tool_calls")
            .is_some_and(|v| v.as_u64().is_none_or(|n| n == 0))
        || body.get("tools").is_some_and(|v| !v.is_array())
    {
        return Err("tool_choice_restricted");
    }
    if body.get("previous_response_id").is_some()
        || super::codex_compaction::body_has_compaction_trigger(body)
        || body["generate"] == false
    {
        return Err("continuation");
    }
    if has_image_tool(body) || codex_tools::inspect(body, context.operation).is_some() {
        return Err("tool_conflict");
    }
    if super::codex_models::manifest_contains_model(&execution.runtime_stored_view(), model)
        == Some(false)
    {
        return Err("unsupported_model");
    }
    let effort = super::codex_request_policy::extract_intent(body).requested_reasoning_effort;
    let scope = CodexImageScope::new(
        &execution.plan,
        accounts,
        operation,
        &[
            model,
            crate::domain::usage::image::SUBSCRIPTION_DEFAULT,
            "generate",
            effort.as_deref().unwrap_or_default(),
        ],
    )
    .ok_or("missing_evidence")?;
    match scope.observed(accounts, now_ms()) {
        Some(Observation::Supported) => (),
        Some(Observation::Unsupported) => return Err("unsupported_model"),
        _ if effort.is_some() => return Err("incompatible_reasoning"),
        _ => return Err("missing_evidence"),
    }
    if !state.share_uses_codex_tool_billing(context).await {
        return Err("missing_value_quota");
    }
    let model = model.to_owned();
    let patch = AutoImagePatch {
        had_tools: body.get("tools").is_some(),
        had_parallel: body.get("parallel_tool_calls").is_some(),
        limit: body.get("max_tool_calls").cloned(),
    };
    let obj = body.as_object_mut().ok_or("unsupported_model")?;
    obj.entry("parallel_tool_calls")
        .or_insert(Value::Bool(false));
    obj.entry("tools")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("tool_choice_restricted")?
        .push(json!({"type":"image_generation","action":"generate","output_format":"png"}));
    codex_tools::set_defaults(body);
    let mut plan = codex_tools::request_plan(body, context.operation, surface);
    plan.binding_fingerprint =
        Some(crate::domain::sharing::capability_intent::binding_fingerprint(&execution.plan));
    let result = if plan
        .codex_tools
        .as_ref()
        .is_none_or(|t| t.blocked.is_some())
        || plan.invalid_reason.is_some()
    {
        Err("tool_conflict")
    } else {
        state
            .check_codex_chat_image_price(context, &model, &plan)
            .await
    };
    if let Err(reason) = result {
        patch.restore(body);
        return Err(reason);
    }
    Ok((scope, patch))
}

pub(super) fn encode(body: &Value) -> Result<Bytes, ProxyError> {
    serde_json::to_vec(body).map(Bytes::from).map_err(|error| {
        ProxyError::bad_gateway(format!("encode Codex hosted image request: {error}"))
    })
}

pub(super) fn forced(body: &Value) -> bool {
    let choice = &body["tool_choice"];
    if is_choice(choice) {
        return true;
    }
    if choice.as_str() == Some("required") {
        let mut tools = declared_tools(body).peekable();
        return tools.peek().is_some() && tools.all(is_tool);
    }
    choice.get("mode").and_then(Value::as_str) == Some("required")
        && allowed_tools(choice).is_some_and(|tools| !tools.is_empty() && tools.iter().all(is_tool))
}

pub(super) fn check_models(body: &Value, diagnostic: bool) -> Result<(), ProxyError> {
    for tool in declared_tools(body).filter(|t| is_tool(t)) {
        if let Some(id) = tool.get("model") {
            if !id.as_str().is_some_and(|id| {
                crate::domain::usage::image::image_supported(id, false, diagnostic)
            }) {
                return Err(ProxyError::bad_request("Unverified subscription image model. Test the exact variant with the provider diagnostic"));
            }
        }
    }
    Ok(())
}

pub(super) fn validate(body: &Value, lite: bool, strip: bool) -> Result<(), ProxyError> {
    if (lite || strip) && forced(body) {
        let reason = if lite {
            "this Codex Responses Lite request"
        } else {
            "this Codex Provider's image tool policy"
        };
        return Err(ProxyError::bad_request(format!(
            "image_generation cannot be forced on {reason}. Use /v1/images/generations or /v1/images/edits"
        )));
    }
    Ok(())
}

pub(super) fn validate_bytes(body: &[u8], lite: bool, strip: bool) -> Result<(), ProxyError> {
    if !lite && !strip {
        return Ok(());
    }
    let value = serde_json::from_slice(body).map_err(|error| {
        ProxyError::bad_request(format!("invalid Codex Responses JSON: {error}"))
    })?;
    validate(&value, lite, strip)
}

/// Remove optional declarations and any corresponding entries from a mixed
/// allowed-tools selection. The forced-selection guard runs before stripping.
pub(super) fn strip_tools(body: &mut Value) -> bool {
    fn strip_list(tools: Option<&mut Value>) -> bool {
        let Some(tools) = tools.and_then(Value::as_array_mut) else {
            return false;
        };
        let before = tools.len();
        tools.retain(|tool| !is_tool(tool));
        tools.len() != before
    }

    let mut stripped = strip_list(body.get_mut("tools"));
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            if item.get("type").and_then(Value::as_str) == Some("additional_tools") {
                stripped |= strip_list(item.get_mut("tools"));
            }
        }
    }
    if let Some(choice) = body.get_mut("tool_choice") {
        let allowed_changed =
            allowed_tools(choice).is_some() && strip_list(choice.get_mut("tools"));
        stripped |= allowed_changed;
        if is_choice(choice)
            || (allowed_changed && allowed_tools(choice).is_some_and(Vec::is_empty))
        {
            body.as_object_mut()
                .expect("tool_choice belongs to an object")
                .remove("tool_choice");
            stripped = true;
        }
    }
    stripped
}

pub(super) fn is_result(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("image_generation_call")
}

pub(super) fn completed_result(item: &Value) -> Option<&str> {
    if !matches!(
        item.get("status").and_then(Value::as_str),
        None | Some("completed")
    ) {
        return None;
    }
    item.get("result")
        .and_then(Value::as_str)
        .filter(|result| !result.is_empty())
}

/// Validate without allocating an additional full decoded copy of the image.
pub(super) fn image_mime(
    base64: &str,
    output_format: Option<&str>,
) -> Result<&'static str, ProxyError> {
    let limit = remote_image::MAX_CODEX_IMAGE_BYTES;
    let invalid = || {
        ProxyError::bad_gateway(
            "Codex hosted image result is invalid or exceeds the image size limit",
        )
    };
    if base64.len() > limit.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let mut decoder = base64::read::DecoderReader::new(base64.as_bytes(), &STANDARD);
    let mut header = [0u8; 12];
    let mut length = 0;
    while length < header.len() {
        let read = decoder.read(&mut header[length..]).map_err(|_| invalid())?;
        if read == 0 {
            break;
        }
        length += read;
    }
    let bytes = std::io::copy(&mut decoder.take((limit + 1) as u64), &mut std::io::sink())
        .map_err(|_| invalid())?;
    let mime = remote_image::detect_image_mime(&header[..length]).ok_or_else(invalid)?;
    let matches_format = match output_format {
        None | Some("") => true,
        Some("jpg" | "jpeg") => mime == "image/jpeg",
        Some("png") => mime == "image/png",
        Some("webp") => mime == "image/webp",
        Some(_) => false,
    };
    if length as u64 + bytes > limit as u64 || !matches_format {
        return Err(invalid());
    }
    Ok(mime)
}

pub(super) fn chat_image(index: usize, mime: &str, base64: &str) -> Value {
    json!({
        "index": index,
        "type": "image_url",
        "image_url": {"url": format!("data:{mime};base64,{base64}")}
    })
}
