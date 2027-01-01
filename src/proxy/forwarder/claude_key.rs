//! Messages-to-Messages capability negotiation for the API key driver.
use super::{
    Bytes, HeaderMap, HeaderName, HeaderValue, ProviderExecution, ProxyError, ProxyRoute, Value,
};
use crate::domain::providers::registry::UpstreamProtocol;
use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 8 * 1024;
const COUNTING: &str = "token-counting-2024-11-01";

pub(super) fn enabled(execution: &ProviderExecution, route: ProxyRoute) -> bool {
    matches!(
        route,
        ProxyRoute::ClaudeMessages | ProxyRoute::ClaudeCountTokens
    ) && execution.driver_is("http.anthropic_messages")
        && execution.plan.upstream_protocol == UpstreamProtocol::AnthropicMessages
}

pub(super) fn version(headers: &HeaderMap) -> Option<String> {
    let value = headers.get("anthropic-version")?.to_str().ok()?.trim();
    (value.len() == 10 && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok())
        .then(|| value.to_owned())
}

// The legacy thinking optimizer appends this field after ingress. Extract it
// before count_tokens normalization, even when a configured header wins.
pub(super) fn take_body_betas(body: &mut Bytes) -> Result<Option<Value>, ProxyError> {
    let mut input: Value = serde_json::from_slice(body)?;
    let betas = input
        .as_object_mut()
        .and_then(|obj| obj.remove("anthropic_beta"));
    if betas.is_some() {
        *body = Bytes::from(serde_json::to_vec(&input)?);
    }
    Ok(betas)
}

fn merged_beta<'a>(
    headers: &'a HeaderMap,
    internal: Option<&'a Value>,
    count: bool,
) -> Option<String> {
    let mut seen = HashSet::new();
    let mut merged = String::new();
    let mut bytes = 0;
    let mut append = |line: &'a str| {
        bytes += line.len() + usize::from(bytes > 0);
        if bytes > MAX_BYTES {
            return None;
        }
        for item in line
            .split(',')
            .map(|v| v.trim_matches([' ', '\t']))
            .filter(|v| !v.is_empty())
        {
            // Header names and capability identifiers use the HTTP token grammar.
            HeaderName::from_bytes(item.as_bytes()).ok()?;
            if item
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("oauth-"))
                || !seen.insert(item)
            {
                continue;
            }
            if !merged.is_empty() {
                merged.push(',');
            }
            merged.push_str(item);
        }
        Some(())
    };
    for line in headers.get_all("anthropic-beta") {
        append(line.to_str().ok()?)?;
    }
    match internal {
        Some(Value::Array(items)) => {
            for item in items {
                append(item.as_str()?)?;
            }
        }
        Some(Value::String(line)) => append(line)?,
        _ => {}
    }
    if count && !seen.contains(COUNTING) {
        if !merged.is_empty() {
            merged.push(',');
        }
        merged.push_str(COUNTING);
    }
    if merged.is_empty() || merged.len() > MAX_BYTES {
        return None;
    }
    HeaderValue::from_str(&merged).ok()?;
    Some(merged)
}

// The runtime fingerprint includes the Provider key, endpoint and driver.
// Keep only rejection times, never client header values or credentials.
const TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ENTRIES: usize = 512;
static REJECTED: Mutex<BTreeMap<(String, u64), Instant>> = Mutex::new(BTreeMap::new());

fn scope(execution: &ProviderExecution) -> (String, u64) {
    (
        execution.plan.runtime_fingerprint.clone(),
        execution.plan.provider_revision,
    )
}

pub(super) fn remember_rejection(execution: &ProviderExecution) {
    let Ok(mut entries) = REJECTED.lock() else {
        return;
    };
    let now = Instant::now();
    entries.retain(|_, at| now.duration_since(*at) < TTL);
    entries.insert(scope(execution), now);
    if entries.len() > MAX_ENTRIES {
        if let Some(key) = entries
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(key, _)| key.clone())
        {
            entries.remove(&key);
        }
    }
}

pub(super) fn append_beta(
    execution: &ProviderExecution,
    target: &mut Vec<(String, String)>,
    headers: &HeaderMap,
    internal: Option<&Value>,
    count: bool,
) -> bool {
    // Materialized custom headers (including a custom auth slot) are authoritative.
    if target
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("anthropic-beta"))
    {
        return false;
    }
    let Some(beta) = merged_beta(headers, internal, count) else {
        return false;
    };
    if REJECTED.lock().is_ok_and(|entries| {
        entries
            .get(&scope(execution))
            .is_some_and(|at| at.elapsed() < TTL)
    }) {
        return false;
    }
    target.push(("anthropic-beta".into(), beta));
    true
}

pub(super) fn bare_rejection(body: &[u8]) -> bool {
    let matches = |s: &str| s.trim().eq_ignore_ascii_case("invalid beta flag");
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::String(value)) => matches(&value),
        Ok(value) => {
            let error = value.get("error").unwrap_or(&value);
            error
                .get("message")
                .unwrap_or(error)
                .as_str()
                .is_some_and(matches)
                && crate::domain::usage::value_pricing::empty_http_error(400, body)
        }
        Err(_) => std::str::from_utf8(body).is_ok_and(matches),
    }
}
