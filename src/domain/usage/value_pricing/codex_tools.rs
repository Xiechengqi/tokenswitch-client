//! Frozen Share prices for bounded Codex hosted operations. The signed exact
//! qualifier identifies the tool contract and the payer of an existing store.
use super::{ResourcePlan, ResourceUsage, ValueTokens, RESOURCE_ESTIMATE_VERSION};
use crate::domain::{
    sharing::{capabilities::ShareOperation, capability_intent::declared_tools},
    usage::store::InferenceOperation,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const POLICY: &str = "codex-hosted-tools-v1";
const FAMILY: &str = "codex-v1";
pub(crate) const MAX_CALLS: u64 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedToolRequest {
    pub quantities: BTreeMap<String, u64>,
    #[serde(default)]
    pub surface: String,
    #[serde(default)]
    pub max_calls: Option<u64>,
    /// A single image tool with measured inputs and parallel calls disabled.
    /// This records the request shape, not an upstream call-count guarantee.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub serial_image: bool,
    /// Local-only proof of a child dispatch. Never deserialize a caller's parent.
    #[serde(skip)]
    pub(crate) bridge_parent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_binding: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

pub(crate) fn billed_operation(op: &ShareOperation) -> bool {
    matches!(
        op,
        ShareOperation::WebSearch
            | ShareOperation::FileSearch
            | ShareOperation::ImageGenerate
            | ShareOperation::ImageEdit
            | ShareOperation::CodeExecution
    )
}

fn hosted(tool: &Value) -> bool {
    tool["type"].as_str().is_some_and(|s| {
        s.starts_with("web_search")
            || matches!(s, "image_generation" | "file_search" | "code_interpreter")
    })
}

/// Applies to the actual outbound request. Lower caller limits are preserved.
pub(crate) fn set_defaults(body: &mut Value) -> bool {
    let has_image = declared_tools(body).any(|t| t["type"] == "image_generation");
    if !has_image && !declared_tools(body).any(hosted) && !body["previous_response_id"].is_string()
    {
        return false;
    }
    if has_image {
        // Codex rejects max_tool_calls on image requests. Never manufacture
        // one or silently drop a limit the caller explicitly required.
        body["parallel_tool_calls"] = json!(false);
    } else if body
        .get("max_tool_calls")
        .is_none_or(|v| v.as_u64().is_some_and(|n| n > MAX_CALLS))
    {
        body["max_tool_calls"] = json!(MAX_CALLS);
    }
    fn image_defaults(group: &mut Value) {
        if let Some(tools) = group.get_mut("tools").and_then(Value::as_array_mut) {
            for t in tools.iter_mut().filter(|t| t["type"] == "image_generation") {
                for (key, value) in [
                    ("model", crate::domain::usage::image::SUBSCRIPTION_DEFAULT),
                    ("size", "1024x1024"),
                    ("quality", "medium"),
                ] {
                    if t.get(key).is_none() {
                        t[key] = json!(value);
                    }
                }
            }
        }
    }
    image_defaults(body);
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        for group in items.iter_mut().filter(|v| v["type"] == "additional_tools") {
            image_defaults(group);
        }
    }
    true
}

fn dimensions(value: &Value) -> Result<(usize, usize), &'static str> {
    if value.get("file_id").is_some_and(|id| !id.is_null()) {
        return Err("reference image file IDs cannot be measured");
    }
    let url = value
        .as_str()
        .or_else(|| value.get("image_url").and_then(Value::as_str))
        .ok_or("reference image must be materialized before billing")?;
    let (prefix, data) = url
        .split_once(',')
        .filter(|(p, _)| p.starts_with("data:image/") && p.ends_with(";base64"))
        .ok_or("reference image dimensions unavailable")?;
    if !matches!(
        prefix,
        "data:image/png;base64" | "data:image/jpeg;base64" | "data:image/webp;base64"
    ) {
        return Err("unsupported reference image format");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(
            data.get(..data.len().min(262144))
                .ok_or("invalid image encoding")?,
        )
        .map_err(|_| "invalid image encoding")?;
    let format = imagesize::image_type(&bytes).map_err(|_| "invalid reference image header")?;
    if !matches!(
        (prefix, format),
        ("data:image/png;base64", imagesize::ImageType::Png)
            | ("data:image/jpeg;base64", imagesize::ImageType::Jpeg)
            | ("data:image/webp;base64", imagesize::ImageType::Webp)
    ) {
        return Err("reference image type differs from its media type");
    }
    let size =
        imagesize::blob_size(&bytes).map_err(|_| "cannot verify reference image dimensions")?;
    if size.width == 0 || size.height == 0 || size.width > 1024 || size.height > 1024 {
        return Err("reference image exceeds the 1024 by 1024 billing tier");
    }
    Ok((size.width, size.height))
}
pub(crate) fn image_model(model: &str) -> bool {
    model == crate::domain::usage::image::SUBSCRIPTION_DEFAULT
}

/// OAuth accepts versioned selectors but only this tool name reaches the
/// upstream. Preview must check exactly the same tariff as admission.
pub(crate) const OUTBOUND_WEB_SEARCH: &str = "web_search";

pub(crate) fn search_variant(kind: &str) -> bool {
    matches!(
        kind,
        OUTBOUND_WEB_SEARCH
            | "web_search_2025_08_26"
            | "web_search_preview"
            | "web_search_preview_2025_03_11"
    )
}

fn image_plan(
    body: &Value,
    tool: &Value,
    operation: InferenceOperation,
    direct: bool,
    q: &mut BTreeMap<String, u64>,
) -> Result<(), &'static str> {
    let model = tool["model"]
        .as_str()
        .filter(|m| image_model(m))
        .ok_or("image tool model not resolved")?;
    if tool["size"] != "1024x1024"
        || tool["quality"] != "medium"
        || tool
            .get("partial_images")
            .is_some_and(|v| v.as_u64() != Some(0))
        || body.get("n").is_some_and(|v| v.as_u64() != Some(1))
        || tool.get("n").is_some_and(|v| v.as_u64() != Some(1))
    {
        return Err("USD image tier requires one 1024x1024 medium image without partial previews");
    }
    if body
        .get("previous_response_id")
        .is_some_and(|v| !v.is_null())
        || body.get("conversation").is_some_and(|v| !v.is_null())
        || body.pointer("/prompt/id").is_some()
    {
        return Err("inherited image input cannot be measured");
    }
    let mut reference = None;
    let mut add = |v: &Value| {
        if reference.is_some() {
            return Err("the edit tier supports one reference image");
        }
        reference = Some(dimensions(v)?);
        Ok(())
    };
    if direct {
        if let Some(images) = body.get("images").and_then(Value::as_array) {
            for image in images {
                add(image)?;
            }
        }
    } else if let Some(items) = body.get("input").and_then(Value::as_array) {
        for item in items {
            if matches!(
                item["type"].as_str(),
                Some("image_generation_call" | "item_reference" | "input_file")
            ) || item.as_str().is_some()
            {
                return Err("unmeasured image history");
            }
            if item["type"] == "input_image" {
                add(item)?;
            }
            // Responses can carry reference images inside the output of client tools.
            // Inspect protocol content parts only. Function arguments and textual JSON are opaque.
            let output = match item["type"].as_str() {
                Some(
                    "function_call_output" | "custom_tool_call_output" | "computer_call_output",
                ) => item.get("output"),
                _ => None,
            };
            let parts = item
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .chain(output.and_then(Value::as_array).into_iter().flatten())
                .chain(output.filter(|value| value.is_object()));
            for part in parts {
                match part["type"].as_str() {
                    Some("input_image" | "computer_screenshot") => add(part)?,
                    Some("input_file" | "item_reference" | "image_generation_call") => {
                        return Err("unmeasured image file")
                    }
                    _ => {}
                }
            }
        }
    }
    if tool
        .get("background")
        .is_some_and(|b| b != "auto" && b != "opaque")
    {
        return Err("the USD image tier requires an opaque or default background");
    }
    if let Some(mask) = tool.get("input_image_mask").or_else(|| body.get("mask")) {
        if Some(dimensions(mask)?) != reference {
            return Err("mask and reference must have matching dimensions");
        }
    }
    if (operation == InferenceOperation::ImageEdit || tool["action"] == "edit")
        && reference.is_none()
    {
        return Err("one reference image is required");
    }
    q.insert(format!("image.output/{FAMILY}/{model}/1024x1024/medium"), 1);
    if reference.is_some() {
        let fidelity = match tool.get("input_fidelity").and_then(Value::as_str) {
            None | Some("high") => "high",
            Some("low") => "low",
            _ => return Err("unsupported reference fidelity"),
        };
        let mask = if tool
            .get("input_image_mask")
            .or_else(|| body.get("mask"))
            .is_some()
        {
            "mask"
        } else {
            "plain"
        };
        q.insert(
            format!("image.output/{FAMILY}/{model}/reference/{fidelity}/{mask}"),
            1,
        );
    }
    Ok(())
}

pub fn inspect(body: &Value, operation: InferenceOperation) -> Option<HostedToolRequest> {
    let direct = matches!(
        operation,
        InferenceOperation::ImageEdit | InferenceOperation::ImageGeneration
    ) && body.get("tools").is_none();
    let tools: Vec<_> = declared_tools(body).filter(|t| hosted(t)).collect();
    if !direct && tools.is_empty() {
        return None;
    }
    let mut result = HostedToolRequest::default();
    let mut run = || -> Result<(), &'static str> {
        if direct {
            return image_plan(body, body, operation, true, &mut result.quantities);
        }
        // An opaque shared call count cannot prove separate per-tool ceilings.
        if declared_tools(body).any(|tool| {
            matches!(tool["type"].as_str(), Some("namespace" | "allowed_tools"))
                && !crate::domain::sharing::capability_intent::operations(
                    tool,
                    InferenceOperation::Unknown,
                )
                .is_empty()
        }) {
            return Err("declare billable hosted tools at the response level");
        }
        if tools.len() != 1 {
            return Err("USD hosted tools require one bounded tool type per response");
        }
        let tool = tools[0];
        let kind = tool["type"].as_str().unwrap_or_default();
        if kind == "image_generation" {
            if body.get("max_tool_calls").is_some() {
                return Err("Codex image generation does not support max_tool_calls");
            }
            if body["parallel_tool_calls"] != false {
                return Err("USD image generation requires parallel_tool_calls=false");
            }
            image_plan(body, tool, operation, false, &mut result.quantities)?;
            result.serial_image = true;
            return Ok(());
        }
        let limit = body["max_tool_calls"]
            .as_u64()
            .filter(|n| (1..=MAX_CALLS).contains(n))
            .ok_or("hosted tool call limit is unavailable")?;
        let key =
            match kind {
                kind if search_variant(kind) => {
                    format!("tool.web_search/{FAMILY}/{kind}")
                }
                "file_search" => {
                    let ids = tool["vector_store_ids"]
                        .as_array()
                        .filter(|ids| ids.len() == 1)
                        .ok_or("file search requires one owner-funded existing vector store")?;
                    let id = ids[0]
                        .as_str()
                        .filter(|id| {
                            id.starts_with("vs_")
                                && (4..=256).contains(&id.len())
                                && id
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                        })
                        .ok_or("invalid vector store")?;
                    format!(
                        "tool.file_search/{FAMILY}/{}",
                        hex::encode(Sha256::digest(id.as_bytes()))
                    )
                }
                "code_interpreter" => return Err(
                    "Codex OAuth does not attest container billing intervals, expiry and release",
                ),
                _ => return Err("unknown search tool tariff"),
            };
        result.quantities.insert(key, limit);
        Ok(())
    };
    if let Err(reason) = run() {
        result.blocked = Some(reason.into());
    }
    Some(result)
}

/// A continuation may inherit a known search declaration. Rebind its price
/// to this generation's transport and its actual outbound shared call limit.
pub fn inherit(plan: &mut ResourcePlan, prior: &ResourcePlan) {
    let Some(current) = plan.codex_tools.as_mut() else {
        return;
    };
    if !prior.operations.iter().any(billed_operation) {
        return;
    }
    let Some((old, limit)) = prior.codex_tools.as_ref().zip(current.max_calls) else {
        current.blocked = Some("inherited hosted tool limits cannot be verified".into());
        return;
    };
    if old.quantities.len() != 1 || !prior.codex_tool_billing {
        current.blocked =
            Some("inherited image inputs or tool declarations cannot be measured".into());
        return;
    }
    let (key, _) = old.quantities.first_key_value().expect("checked length");
    if !key.starts_with("tool.web_search/") && !key.starts_with("tool.file_search/") {
        current.blocked = Some("start a new image request with an explicit reference".into());
        return;
    }
    let key = key.replacen(
        &format!("/codex-v1/{}/", old.surface),
        &format!("/codex-v1/{}/", current.surface),
        1,
    );
    if !current.quantities.is_empty() && !current.quantities.contains_key(&key) {
        current.blocked =
            Some("a change of hosted tool variant requires a new response context".into());
        return;
    }
    current.quantities.insert(key, limit);
}

pub fn activate(
    plan: &mut ResourcePlan,
    share: &str,
    email: &str,
    installation: &str,
) -> Result<(), String> {
    let Some(tools) = &mut plan.codex_tools else {
        return Err("No bounded billing contract for inherited or implicit hosted tools".into());
    };
    if let Some(reason) = &tools.blocked {
        return Err(reason.clone());
    }
    if tools.quantities.is_empty() {
        return Err("No bounded billing contract for the requested hosted tool".into());
    }
    for key in plan.quantities.keys() {
        let base = key.split('/').next().unwrap_or(key);
        if !tools
            .quantities
            .keys()
            .any(|k| k.split('/').next() == Some(base))
        {
            return Err("Unbounded additional resource in hosted tool request".into());
        }
    }
    plan.quantities = tools
        .quantities
        .iter()
        .map(|(key, n)| {
            if key.starts_with("tool.file_search/") {
                let (prefix, store) = key.rsplit_once('/').expect("qualified store price");
                (
                    format!("{prefix}/{}/{store}", store_scope(share, email)),
                    *n,
                )
            } else {
                (key.clone(), *n)
            }
        })
        .collect();
    let binding = plan
        .binding_fingerprint
        .as_deref()
        .ok_or("Missing Codex runtime binding")?;
    tools.verified_binding = Some(billing_binding(installation, binding));
    plan.codex_tool_billing = true;
    Ok(())
}

pub fn store_scope(share: &str, email: &str) -> String {
    let hash = Sha256::digest(format!("{share}\n{}", email.to_ascii_lowercase()));
    hex::encode(&hash[..16])
}

/// The administrator copies this public identifier from the grant preview.
pub fn billing_binding(installation: &str, fingerprint: &str) -> String {
    hex::encode(Sha256::digest(format!("{installation}\n{fingerprint}")))
}

/// Signed v2 snapshots carry attestations as reserved, zero-valued metadata.
/// A positive price on a billing dimension never implies verified limits.
pub fn verification_key(binding: &str, key: &str) -> String {
    let dimension = key.split('/').next().unwrap_or(key);
    let digest = hex::encode(Sha256::digest(format!("{binding}\n{key}")));
    format!("{dimension}/codex-verified-v1/{digest}")
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verification {
    Manual,
    Bounded,
}

/// Only these outbound shapes have a Client-enforced request policy. A price, a base
/// fallback, or a marker from a different transport is insufficient.
pub(crate) fn verification(
    rates: &BTreeMap<String, String>,
    binding: &str,
    key: &str,
) -> Option<Verification> {
    let rate = super::unsigned_decimal(rates.get(key)?).ok()?;
    if rate == 0 || rate > i128::from(i64::MAX) || binding.is_empty() {
        return None;
    }
    let marked = |k: &str| rates.get(k).is_some_and(|v| v == "0");
    let (dimension, tail) = key.split_once("/codex-v1/")?;
    let (surface, variant) = tail.split_once('/')?;
    let bounded = match (dimension, surface) {
        ("tool.web_search", "http" | "ws") => variant == OUTBOUND_WEB_SEARCH,
        ("image.output", "http" | "ws" | "images" | "images-bridge") => {
            variant.split_once('/').is_some_and(|(model, shape)| {
                image_model(model)
                    && matches!(
                        shape,
                        "1024x1024/medium"
                            | "reference/high/plain"
                            | "reference/high/mask"
                            | "reference/low/plain"
                            | "reference/low/mask"
                    )
            })
        }
        _ => false,
    };
    if bounded
        && binding.len() == 64
        && binding
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        && marked(&format!("{dimension}/codex-bounded-v1/{tail}"))
    {
        Some(Verification::Bounded)
    } else if marked(&verification_key(binding, key)) {
        Some(Verification::Manual)
    } else {
        None
    }
}

/// Admission and chat auto-injection both verify the frozen outbound plan.
/// Scoped file-search prices always require a binding-specific attestation.
pub(crate) fn verified_plan(rates: &BTreeMap<String, String>, plan: &ResourcePlan) -> bool {
    let Some(tools) = &plan.codex_tools else {
        return false;
    };
    let Some(binding) = tools.verified_binding.as_deref() else {
        return false;
    };
    if !plan.codex_tool_billing || tools.blocked.is_some() || plan.quantities.is_empty() {
        return false;
    }
    plan.quantities
        .iter()
        .all(|(key, &n)| match verification(rates, binding, key) {
            None => false,
            Some(Verification::Manual) => true,
            Some(Verification::Bounded) => {
                if tools.quantities != plan.quantities
                    || key.split('/').nth(2) != Some(&tools.surface)
                {
                    return false;
                }
                if key.starts_with("tool.web_search/") {
                    plan.quantities.len() == 1
                        && (1..=MAX_CALLS).contains(&n)
                        && tools.max_calls == Some(n)
                } else {
                    n == 1
                        && tools.max_calls.is_none()
                        && (tools.surface == "images" || tools.serial_image)
                        && plan.quantities.len() <= 2
                        && plan.quantities.contains_key(&format!(
                            "image.output/codex-v1/{}/{}/1024x1024/medium",
                            tools.surface,
                            crate::domain::usage::image::SUBSCRIPTION_DEFAULT
                        ))
                }
            }
        })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImageResult {
    pub count: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: u64,
    pub format: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostedToolReceipt {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_called: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_result: Option<ImageResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_image_quality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_credits: Option<String>,
    pub inventory_complete: bool,
    /// Some public shell_call receipts omit whether a local or hosted
    /// environment was used. This cannot prove zero on a hosted plan.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unattributed_shell: bool,
    pub driver: Option<ValueTokens>,
    pub image_tokens: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_usage_reported: bool,
    pub search_actions: Option<u64>,
}

// Estimate only the image tool, never the Share debit or a plan balance.
// GPT-Image-2 Dec 2026 rate card, in hundredths of credits per million tokens.
fn subscription_estimate(u: &Value) -> Option<String> {
    let d = &u["input_tokens_details"];
    let i = d["image_tokens"].as_u64()?;
    let t = d["text_tokens"].as_u64()?;
    if i.checked_add(t)? != u["input_tokens"].as_u64()? {
        return None;
    }
    let (ci, ct) = if d["cached_tokens"].as_u64()? == 0 {
        (0, 0)
    } else {
        let c = &d["cached_tokens_details"];
        let a = c["image_tokens"].as_u64()?;
        let b = c["text_tokens"].as_u64()?;
        if a.checked_add(b)? != d["cached_tokens"].as_u64()? {
            return None;
        }
        (a, b)
    };
    let o = u["output_tokens"].as_u64()?;
    let ot = match u.get("output_tokens_details") {
        None => 0,
        Some(details) => match (details.get("text_tokens"), details.get("image_tokens")) {
            (Some(text), _) => text.as_u64()?,
            (None, Some(image)) => o.checked_sub(image.as_u64()?)?,
            _ => return None,
        },
    };
    let oi = o.checked_sub(ot)?;
    if u["output_tokens_details"]
        .get("image_tokens")
        .is_some_and(|v| v.as_u64() != Some(oi))
    {
        return None;
    }
    let total = u128::from(i.checked_sub(ci)?) * 20000
        + u128::from(t.checked_sub(ct)?) * 12500
        + u128::from(ci) * 5000
        + u128::from(ct) * 3125
        + u128::from(oi) * 75000
        + u128::from(ot) * 25000;
    Some(format!("{}.{:08}", total / 100000000, total % 100000000))
}

impl HostedToolReceipt {
    pub(super) fn observe_result(&mut self, item: &Value) {
        self.image_called = true;
        let Some(data) = item["result"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 64 * 1024 * 1024)
        else {
            return;
        };
        use std::io::Read;
        let mut decoder = base64::read::DecoderReader::new(
            data.as_bytes(),
            &base64::engine::general_purpose::STANDARD,
        );
        let mut head = Vec::new();
        if decoder.by_ref().take(65536).read_to_end(&mut head).is_err() {
            return;
        }
        let Ok(tail) = std::io::copy(&mut decoder, &mut std::io::sink()) else {
            return;
        };
        let format = match imagesize::image_type(&head) {
            Ok(imagesize::ImageType::Png) => "png",
            Ok(imagesize::ImageType::Jpeg) => "jpeg",
            Ok(imagesize::ImageType::Webp) => "webp",
            _ => return,
        };
        let Ok(dim) = imagesize::blob_size(&head) else {
            return;
        };
        let result = self.image_result.get_or_insert_with(Default::default);
        result.count = result.count.saturating_add(1);
        result.bytes = result.bytes.saturating_add(tail + head.len() as u64);
        result.width = u32::try_from(dim.width).ok();
        result.height = u32::try_from(dim.height).ok();
        result.format = format.into();
        self.reported_image_quality = reported_quality(item);
    }

    pub(super) fn observe_image_usage(&mut self, usage: &Value) {
        if usage.is_object() {
            self.image_credits = subscription_estimate(usage);
        }
        if let Some(tokens) = usage["input_tokens"]
            .as_u64()
            .zip(usage["output_tokens"].as_u64())
        {
            self.image_tokens = Some(tokens);
        }
        self.image_usage_reported |= ["images", "input_tokens", "output_tokens", "total_tokens"]
            .iter()
            .any(|field| usage[field].as_u64().is_some_and(|n| n > 0));
    }

    pub(crate) fn has_image_usage(&self) -> bool {
        self.image_usage_reported
            || self
                .image_tokens
                .is_some_and(|(input, output)| input > 0 || output > 0)
    }

    pub fn quantities(&self, raw: &ResourceUsage, plan: &ResourcePlan) -> ResourceUsage {
        let mut receipt = self.clone();
        // Image work can be reported even when the terminal output list is empty.
        // Without a counted result, neither output nor reference costs are known.
        if (receipt.has_image_usage() || receipt.image_called)
            && (raw
                .quantities
                .get("image.output")
                .copied()
                .unwrap_or_default()
                == 0
                || (raw.source != "upstream.image"
                    && receipt.image_called
                    && receipt.image_result.is_none()))
            && plan
                .quantities
                .keys()
                .any(|key| key.starts_with("image.output/"))
        {
            receipt.inventory_complete = false;
        }
        let mut quantities = BTreeMap::new();
        for key in plan.quantities.keys() {
            let base = key.split('/').next().unwrap_or(key);
            let count = if base == "tool.web_search" {
                self.search_actions
            } else {
                raw.quantities.get(base).copied()
            };
            if let Some(count) = count.or_else(|| receipt.inventory_complete.then_some(0)) {
                quantities.insert(key.clone(), count);
            }
        }
        ResourceUsage {
            response_id: raw.response_id.clone(),
            quantities,
            estimated: raw.estimated || (receipt.image_called && !receipt.inventory_complete),
            source: "upstream.protocol".into(),
            version: RESOURCE_ESTIMATE_VERSION.into(),
            codex_receipt: Some(receipt),
        }
    }
}

fn reported_quality(item: &Value) -> Option<String> {
    item["quality"]
        .as_str()
        .filter(|q| matches!(*q, "low" | "medium" | "high"))
        .map(str::to_owned)
}

/// Dedicated Images validates the output separately (its parser supports
/// much larger frames than the general streaming usage observer).
pub(crate) fn image_receipt(response: &Value, count: usize, direct: bool) -> ResourceUsage {
    let usage = &response["usage"];
    let image = if direct {
        usage
    } else {
        &response["tool_usage"]["image_gen"]
    };
    let mut receipt = HostedToolReceipt {
        inventory_complete: true,
        driver: if direct { None } else { driver_tokens(usage) },
        ..Default::default()
    };
    receipt.image_called = true;
    receipt.reported_image_quality = reported_quality(response)
        .or_else(|| reported_quality(&response["data"][0]))
        .or_else(|| reported_quality(&response["output"][0]));
    receipt.observe_image_usage(image);
    ResourceUsage {
        response_id: response["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .map(str::to_owned),
        quantities: BTreeMap::from([("image.output".into(), count as u64)]),
        source: "upstream.image".into(),
        estimated: false,
        version: RESOURCE_ESTIMATE_VERSION.into(),
        codex_receipt: Some(receipt),
    }
}

pub(crate) fn driver_tokens(usage: &Value) -> Option<ValueTokens> {
    let raw = usage.get("input_tokens")?.as_u64()?;
    let cached = usage
        .pointer("/input_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(ValueTokens {
        fresh_input: raw.checked_sub(cached)?,
        output: usage.get("output_tokens")?.as_u64()?,
        cache_read: cached,
        ..Default::default()
    })
}
pub fn price_driver(
    model: &super::ExecutionModelPrice,
    tier: &str,
    tokens: &ValueTokens,
) -> Result<super::PricedValue, super::ValueError> {
    match model.price_or_highest_tier(tier, tokens) {
        Err(super::ValueError::PriceUnavailable) if tokens.cache_read > 0 => {
            let fresh = ValueTokens {
                fresh_input: tokens.raw_input()?,
                output: tokens.output,
                ..Default::default()
            };
            let mut price = model.price_or_highest_tier(tier, &fresh)?;
            price.conservative_cache_ttl = true;
            Ok(price)
        }
        result => result,
    }
}
pub fn request_plan(body: &Value, operation: InferenceOperation, surface: &str) -> ResourcePlan {
    let mut plan = super::resource_request_plan(body, operation);
    plan.codex_tools = inspect(body, operation).or_else(|| {
        body["previous_response_id"]
            .is_string()
            .then(HostedToolRequest::default)
    });
    if let Some(tools) = &mut plan.codex_tools {
        tools.surface = surface.into();
        tools.max_calls = body["max_tool_calls"]
            .as_u64()
            .filter(|n| (1..=MAX_CALLS).contains(n));
        tools.quantities = std::mem::take(&mut tools.quantities)
            .into_iter()
            .map(|(key, n)| {
                (
                    key.replacen("/codex-v1/", &format!("/codex-v1/{surface}/"), 1),
                    n,
                )
            })
            .collect();
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::usage::value_pricing::ResourceUsageObserver;
    const PNG:&str="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

    #[test]
    fn bounded_defaults_require_an_exact_signed_shape_and_its_request_controls() {
        for (operation, surface, mut body) in [
            (
                InferenceOperation::ImageGeneration,
                "images",
                json!({"model":"gpt-image-2","size":"1024x1024","quality":"medium","n":1}),
            ),
            (
                InferenceOperation::ImageEdit,
                "images-bridge",
                json!({"tools":[{"type":"image_generation","action":"edit"}],"input":[{"type":"input_image","image_url": PNG}]}),
            ),
            (
                InferenceOperation::Responses,
                "http",
                json!({"tools":[{"type":"image_generation"}]}),
            ),
            (
                InferenceOperation::Responses,
                "ws",
                json!({"tools":[{"type":"web_search"}],"max_tool_calls":999}),
            ),
        ] {
            set_defaults(&mut body);
            let mut plan = request_plan(&body, operation, surface);
            plan.binding_fingerprint = Some("oauth".into());
            activate(&mut plan, "share", "owner@example.test", "installation").unwrap();
            let mut rates = BTreeMap::new();
            for key in plan.quantities.keys() {
                rates.insert(key.clone(), "30000000000".into());
                rates.insert(key.replace("/codex-v1/", "/codex-bounded-v1/"), "0".into());
            }
            assert!(verified_plan(&rates, &plan), "{surface}");
            if matches!(surface, "http" | "images-bridge") {
                let mut missing = plan.clone();
                let tools = missing.codex_tools.as_mut().unwrap();
                assert!(tools.serial_image);
                assert_eq!(tools.max_calls, None);
                tools.serial_image = false;
                assert!(!verified_plan(&rates, &missing));
            }
            let mut bad = plan.clone();
            *bad.quantities.values_mut().next().unwrap() += 1;
            assert!(!verified_plan(&rates, &bad));
            let mut bad = plan.clone();
            bad.codex_tools.as_mut().unwrap().surface = "other".into();
            assert!(!verified_plan(&rates, &bad));
            let key = plan.quantities.keys().next().unwrap();
            let marker = key.replace("/codex-v1/", "/codex-bounded-v1/");
            rates.insert(marker.clone(), "1".into());
            assert!(!verified_plan(&rates, &plan));
            rates.remove(&marker);
            assert!(!verified_plan(&rates, &plan));
            rates.insert(marker, "0".into());
            rates.insert(key.clone(), "0".into());
            assert!(!verified_plan(&rates, &plan));
        }
        for key in [
            "tool.file_search/codex-v1/http/scope/store",
            "tool.code_execution/codex-v1/http/container",
            "image.output/codex-v1/ws/gpt-image-2/1024x1024/high",
            "image.output/codex-v1/http/gpt-image-2/2048x2048/medium",
            "tool.web_search/codex-v1/images/web_search",
            "tool.web_search/codex-v1/http/web_search_preview",
        ] {
            let rates = BTreeMap::from([
                (key.into(), "10".into()),
                (key.replace("/codex-v1/", "/codex-bounded-v1/"), "0".into()),
            ]);
            assert!(verification(&rates, &"a".repeat(64), key).is_none());
        }
    }

    #[test]
    fn codex_images_reject_unsupported_caller_caps_and_unverified_shapes() {
        let mut body = json!({"input":[{"type":"additional_tools","tools":[{"type":"image_generation","action":"generate"}]}],"parallel_tool_calls":true});
        set_defaults(&mut body);
        assert_eq!(body["parallel_tool_calls"], false);
        assert!(body.get("max_tool_calls").is_none());
        let check = |v: &Value| inspect(v, InferenceOperation::Responses).unwrap();
        assert!(check(&body).serial_image);
        for limit in [json!(1), json!(0), json!(null), json!("1")] {
            let mut capped = body.clone();
            capped["max_tool_calls"] = limit.clone();
            set_defaults(&mut capped);
            assert_eq!(capped["max_tool_calls"], limit);
            assert!(check(&capped).blocked.is_some());
        }
        for parallel in [json!(true), json!(null)] {
            let mut bad = body.clone();
            bad["parallel_tool_calls"] = parallel;
            assert!(check(&bad).blocked.is_some());
        }
        body["input"][0]["tools"][0]["n"] = json!(2);
        assert!(check(&body).blocked.is_some());
    }

    #[test]
    fn codex_image_usage_receipts_separate_generation_from_declaration() {
        let item = json!({"type":"image_generation_call","status":"completed","result":PNG.split_once(',').unwrap().1,"id":"img1"});
        let mut observer = ResourceUsageObserver::default();
        observer.observe(&json!({"type":"response.output_item.done","item":item}));
        observer.observe(&json!({"type":"response.completed","response":{"output":[item]}}));
        let receipt = observer.usage().unwrap().codex_receipt.unwrap();
        assert_eq!(receipt.image_result.as_ref().unwrap().count, 1);
        assert_eq!(receipt.image_result.unwrap().width, Some(1));
        let usage = json!({"input_tokens":100,"input_tokens_details":{"text_tokens":100,"image_tokens":0,"cached_tokens":0},"output_tokens":1000});
        assert_eq!(subscription_estimate(&usage).as_deref(), Some("0.76250000"));
        assert!(subscription_estimate(&json!({"input_tokens":0,"output_tokens":1})).is_none());
        let mut missing = ResourceUsageObserver::default();
        missing.observe(&json!({"type":"response.completed","response":{"output":[{"type":"image_generation_call","status":"completed","id":"i"}]}}));
        let raw = missing.usage().unwrap();
        let mut plan = ResourcePlan::default();
        plan.quantities.insert(
            "image.output/codex-v1/http/gpt-image-2/1024x1024/medium".into(),
            1,
        );
        let billed = raw.codex_receipt.as_ref().unwrap().quantities(&raw, &plan);
        assert!(billed.estimated && !billed.codex_receipt.unwrap().inventory_complete);
    }

    #[test]
    fn search_actions_deduplicate_stream_and_summary_and_require_complete_inventory() {
        assert_eq!(verification_key(&"a".repeat(64),"tool.web_search/codex-v1/http/web_search"),"tool.web_search/codex-verified-v1/b44bd4059dfdfacec290de1e143066533c136ea93b92d63fb5d032c363feb180");
        let body = json!({"tools":[{"type":"web_search"}],"max_tool_calls":2});
        let mut plan = request_plan(&body, InferenceOperation::Responses, "ws");
        plan.binding_fingerprint = Some("ws".into());
        activate(&mut plan, "s", "u", "i").unwrap();
        let key = plan.quantities.first_key_value().unwrap().0;
        let search = json!({"id":"s","type":"web_search_call","status":"completed","action":{"type":"search"}});
        let nav = json!({"id":"n","type":"web_search_call","status":"completed","action":{"type":"open_page"}});
        let mut observer = ResourceUsageObserver::default();
        for item in [&search, &search, &nav] {
            observer.observe(&json!({"type":"response.output_item.done","item":item}));
        }
        let partial = observer.usage().unwrap();
        assert!(!partial.codex_receipt.as_ref().unwrap().inventory_complete);
        observer.observe(&json!({"type":"response.completed","response":{"output":[search,nav],"usage":{"input_tokens":6,"output_tokens":2,"input_tokens_details":{"cached_tokens":4}}}}));
        let raw = observer.usage().unwrap();
        let receipt = raw.codex_receipt.as_ref().unwrap();
        assert!(receipt.inventory_complete);
        assert_eq!(receipt.quantities(&raw, &plan).quantities[key], 1);
        assert_eq!(receipt.driver.unwrap().fresh_input, 2);
        let mut empty = ResourceUsageObserver::default();
        empty.observe(
            &json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
        );
        let raw = empty.usage().unwrap();
        assert_eq!(
            raw.codex_receipt
                .as_ref()
                .unwrap()
                .quantities(&raw, &plan)
                .quantities[key],
            0
        );
        let mut truncated = ResourceUsageObserver::default();
        truncated.observe(
            &json!({"type":"response.done","response":{"status":"incomplete","output":[]}}),
        );
        assert!(!truncated
            .usage()
            .and_then(|r| r.codex_receipt)
            .is_some_and(|r| r.inventory_complete));
    }

    #[test]
    fn images_require_bounded_materialized_inputs_and_refuse_mixed_tools() {
        let mut body = json!({"tools":[{"type":"image_generation","action":"edit","input_image_mask":{"image_url":PNG}}],"input":[{"role":"user","content":[{"type":"input_image","image_url":PNG}]}]});
        set_defaults(&mut body);
        let plan = request_plan(&body, InferenceOperation::Responses, "http")
            .codex_tools
            .unwrap();
        assert!(plan.blocked.is_none());
        assert_eq!(plan.quantities.len(), 2);
        assert!(plan
            .quantities
            .keys()
            .any(|k| k.ends_with("/reference/high/mask")));
        for (field, value) in [
            ("partial_images", json!(1)),
            ("size", json!("auto")),
            ("quality", json!("high")),
        ] {
            let mut bad = body.clone();
            bad["tools"][0][field] = value;
            assert!(inspect(&bad, InferenceOperation::Responses)
                .unwrap()
                .blocked
                .is_some());
        }
        let mut from_tool = body.clone();
        from_tool["input"] = json!([{"type":"custom_tool_call_output","call_id":"f","output":[{"type":"input_image","image_url":PNG}]}]);
        assert!(inspect(&from_tool, InferenceOperation::Responses)
            .unwrap()
            .blocked
            .is_none());
        from_tool["input"][0]["output"][0]["file_id"] = json!("file_unmeasured");
        assert!(inspect(&from_tool, InferenceOperation::Responses)
            .unwrap()
            .blocked
            .is_some());
        body["input"][0]["content"][0]["image_url"] = json!("https://example.invalid/image");
        assert!(inspect(&body, InferenceOperation::Responses)
            .unwrap()
            .blocked
            .is_some());
        body["tools"] = json!([{"type":"web_search"},{"type":"image_generation"}]);
        assert!(inspect(&body, InferenceOperation::Responses)
            .unwrap()
            .blocked
            .is_some());
        assert!(inspect(
            &json!({"tools":[{"type":"code_interpreter"}],"max_tool_calls":2}),
            InferenceOperation::Responses
        )
        .unwrap()
        .blocked
        .unwrap()
        .contains("container"));
    }

    #[test]
    fn scoped_store_and_continuation_use_this_generations_verified_route() {
        let mut body = json!({"tools":[{"type":"file_search","vector_store_ids":["vs_example"]}]});
        set_defaults(&mut body);
        let mut prior = request_plan(&body, InferenceOperation::Responses, "ws");
        prior.binding_fingerprint = Some("oauth".into());
        activate(&mut prior, "share", "OWNER@Example.Test", "install").unwrap();
        let key = prior.quantities.keys().next().unwrap();
        assert!(key.contains(&store_scope("share", "owner@example.test")));
        assert!(!key.contains("vs_example"));
        let mut next = json!({"previous_response_id":"resp1","max_tool_calls":1});
        set_defaults(&mut next);
        let mut plan = request_plan(&next, InferenceOperation::Responses, "http");
        inherit(&mut plan, &prior);
        plan.binding_fingerprint = prior.binding_fingerprint.clone();
        activate(&mut plan, "share", "owner@example.test", "install").unwrap();
        assert_eq!(plan.quantities[&key.replace("/ws/", "/http/")], 1);
        assert_ne!(
            store_scope("other", "owner@example.test"),
            store_scope("share", "owner@example.test")
        );
    }
}
