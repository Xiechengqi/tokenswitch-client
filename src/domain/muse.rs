//! Public catalog and credential formats for the two independent Muse services.
use super::accounts::store::{Account, AccountQuota, AccountQuotaTier};
use serde_json::{json, Value};

pub(crate) struct CodeModel {
    pub id: &'static str,
    pub context: u32,
    pub output: u32,
    pub(crate) inputs: &'static [&'static str],
    efforts: &'static [&'static str],
}
const VISION: &[&str] = &["text", "image"];
const MEDIA: &[&str] = &["text", "image", "video", "audio"];
const EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max"];
pub(crate) const CODE_MODELS: &[CodeModel] = &[
    CodeModel {
        id: "muse-spark-1.3",
        context: 1048576,
        output: 65536,
        inputs: VISION,
        efforts: EFFORTS,
    },
    CodeModel {
        id: "muse-spark-1.2",
        context: 1048576,
        output: 65536,
        inputs: VISION,
        efforts: &["minimal", "low", "medium", "high", "xhigh"],
    },
    CodeModel {
        id: "muse-wonder-1.0",
        context: 1007997,
        output: 128000,
        inputs: MEDIA,
        efforts: EFFORTS,
    },
    CodeModel {
        id: "muse-wonder-full-1.0",
        context: 1007997,
        output: 128000,
        inputs: MEDIA,
        efforts: EFFORTS,
    },
    CodeModel {
        id: "muse-ember-1.1",
        context: 1048576,
        output: 524288,
        inputs: MEDIA,
        efforts: EFFORTS,
    },
];
impl CodeModel {
    pub fn metadata(&self) -> Value {
        let variants = self
            .efforts
            .iter()
            .map(|&e| (e.to_string(), json!({"reasoningEffort":e})))
            .collect::<serde_json::Map<_, _>>();
        json!({"name":self.id,"family":self.id.split('-').nth(1),"tool_call":true,"attachment":true,"reasoning":true,
 "is_hidden":false,"limit":{"context":self.context,"output":self.output},"modalities":{"input":self.inputs,"output":["text"]},"variants":variants,"options":{}})
    }
}
pub(crate) fn code_model(id: &str) -> Option<&'static CodeModel> {
    CODE_MODELS.iter().find(|m| m.id == id)
}
pub(crate) fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '*')
}

/// Publish only reference entries and exact IDs explicitly configured by the
/// administrator. A passthrough caller can still try a new text model.
pub(crate) fn code_catalog(policy: &super::providers::runtime::RuntimeModelPolicy) -> Vec<&str> {
    use super::providers::{request_filter::FilterMode, runtime::RuntimeModelPolicy};
    match policy {
        RuntimeModelPolicy::Single { upstream_model } => vec![upstream_model.as_str()]
            .into_iter()
            .filter(|id| valid_model_id(id))
            .collect(),
        RuntimeModelPolicy::Passthrough { request_filter } => {
            let mut ids: Vec<&str> = CODE_MODELS
                .iter()
                .map(|m| m.id)
                .filter(|id| request_filter.as_ref().is_none_or(|f| f.allows(id)))
                .collect();
            if let Some(filter) = request_filter
                .as_ref()
                .filter(|f| f.mode == FilterMode::Allowlist)
            {
                ids.extend(
                    filter
                        .models
                        .iter()
                        .map(String::as_str)
                        .filter(|id| valid_model_id(id) && code_model(id).is_none()),
                );
            }
            ids
        }
    }
}
pub(crate) fn observed_supported(account: &Account, id: &str, now: i64) -> bool {
    model_observation(account, id, now)
        == Some(super::accounts::capability_evidence::AccountCapabilityObservationState::Supported)
}

/// Muse Code provides reference metadata plus exact model receipts. Only fresh
/// positive observations for this account can expand the reference selection.
pub(crate) fn account_catalog<'a>(
    account: &'a Account,
    policy: &'a super::providers::runtime::RuntimeModelPolicy,
    now: i64,
) -> Vec<&'a str> {
    let mut ids = code_catalog(policy);
    if let super::providers::runtime::RuntimeModelPolicy::Passthrough { request_filter } = policy {
        for obs in account
            .capability_observations
            .values()
            .filter(|row| row.capability == "muse_model")
        {
            let id = obs.dimension.as_str();
            if valid_model_id(id)
                && observed_supported(account, id, now)
                && request_filter.as_ref().is_none_or(|f| f.allows(id))
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
    }
    ids.retain(|id| available(account, id, now));
    ids
}

pub(crate) fn code_metadata(id: &str) -> Value {
    code_model(id)
        .map(CodeModel::metadata)
        .unwrap_or_else(|| json!({"source":"configured","verification":"unverified"}))
}

pub(crate) fn available(account: &Account, id: &str, now: i64) -> bool {
    model_observation(account, id, now)
        != Some(
            super::accounts::capability_evidence::AccountCapabilityObservationState::Unsupported,
        )
}
pub(crate) fn key_rejected(account: &Account) -> bool {
    account
        .profile
        .as_ref()
        .and_then(|p| p["rejectedKeyGeneration"].as_u64())
        == Some(account.token_refresh_generation)
}

pub(crate) fn can_infer(account: &Account) -> bool {
    !account.needs_relogin
        && !key_rejected(account)
        && account
            .access_token
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty() && !s.starts_with("dca:"))
}

pub const WEB_MODELS: &[&str] = &["muse-chat"];
pub(crate) fn model_observation(
    account: &super::accounts::store::Account,
    id: &str,
    now: i64,
) -> Option<super::accounts::capability_evidence::AccountCapabilityObservationState> {
    super::accounts::capability_evidence::fresh_observation_state(account, "muse_model", id, now)
}
pub fn valid_session_cookie(header: &str) -> bool {
    if header.is_empty() || header.len() > 16384 {
        return false;
    }
    let mut names = std::collections::BTreeSet::new();
    for pair in header.split(';') {
        let Some((name, value)) = pair.trim_matches(' ').split_once('=') else {
            return false;
        };
        if !matches!(name, "hatch_sess" | "hatch_vml" | "hatch_gw")
            || !names.insert(name)
            || value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b',' | b'"' | b';' | b'\\'))
        {
            return false;
        }
    }
    names.contains("hatch_sess")
}

/// Only project finite categories, never an upstream error string or subscription document.
#[derive(Debug)]
pub(crate) struct MuseError {
    pub status: u16,
    pub code: &'static str,
    pub retry: Option<i64>,
    pub reset: Option<i64>,
}
impl MuseError {
    pub fn parse(doc: &Value, http: Option<u16>, retry: Option<&str>, now: i64) -> Self {
        let e = doc
            .pointer("/response/error")
            .filter(|v| v.is_object())
            .or_else(|| doc.get("error").filter(|v| v.is_object()))
            .unwrap_or(doc);
        let code = e["code"]
            .as_str()
            .or_else(|| e["type"].as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let msg = e["message"].as_str().unwrap_or("").to_ascii_lowercase();
        let status = http
            .map(u64::from)
            .or_else(|| {
                [
                    &e["status"],
                    &e["status_code"],
                    &e["code"],
                    &doc["status"],
                    &doc["status_code"],
                ]
                .into_iter()
                .find_map(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str()?.parse().ok())
                        .filter(|n| (400..=599).contains(n))
                })
            })
            .map(|n| n as u16)
            .unwrap_or_else(|| match code.as_str() {
                "model_not_found" => 404,
                "model_access_denied"
                | "model_not_available"
                | "no_model_access"
                | "subscription_required"
                | "client_attestation_required"
                | "invalid_client_attestation"
                | "attestation_required"
                | "access_denied" => 403,
                "unauthorized" | "invalid_api_key" => 401,
                "rate_limit_exceeded"
                | "quota_exhausted"
                | "subscription_quota_exhausted"
                | "subscription_quota_exceeded"
                | "insufficient_quota" => 429,
                _ => 502,
            });
        let subscription = matches!(
            code.as_str(),
            "subscription_quota_exhausted"
                | "subscription_quota_exceeded"
                | "quota_exhausted"
                | "insufficient_quota"
        ) || msg.contains("subscription quota")
            || msg.contains("subscription usage limit");
        let reset = if status == 429 && subscription {
            future_ms(&e["resets_at"], now)
        } else {
            None
        };
        let code = match status {
            401 => "unauthorized",
            403 | 404
                if matches!(
                    code.as_str(),
                    "model_access_denied"
                        | "model_not_available"
                        | "no_model_access"
                        | "model_not_found"
                ) =>
            {
                "model_access_denied"
            }
            402 => "subscription_required",
            403 if code == "subscription_required" => "subscription_required",
            403 if code.contains("attestation") || msg.contains("client attestation") => {
                "client_attestation_required"
            }
            403 => "access_denied",
            429 if subscription => "subscription_quota_exhausted",
            429 => "rate_limit_exceeded",
            _ => "upstream_error",
        };
        let retry = retry
            .and_then(|s| {
                s.trim().parse::<i64>().ok().or_else(|| {
                    let t = httpdate::parse_http_date(s)
                        .ok()?
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()?;
                    Some((t.as_millis() as i64 - now + 999) / 1000)
                })
            })
            .or_else(|| e["retry_after"].as_i64())
            .or_else(|| e["retry_after_seconds"].as_i64())
            .filter(|s| (0..=2678400).contains(s))
            .or_else(|| reset.map(|t| (t - now + 999) / 1000));
        Self {
            status,
            code,
            reset,
            retry,
        }
    }
    pub fn public(&self) -> Value {
        json!({"code":self.code,"message":self.code,"status":self.status,"resets_at":self.reset.map(|t|t/1000),"retry_after":self.retry})
    }
}
fn future_ms(value: &Value, now: i64) -> Option<i64> {
    value
        .as_i64()?
        .checked_mul(1000)
        .filter(|t| *t > now && *t <= now.saturating_add(31 * 86400000))
}

/// Without an authoritative reset the observation has a freshness limit,
/// never a predicted billing reset. A new reading after expiry may be lower.
pub(crate) fn window_stale(name: &str, reset: Option<i64>, extra: &Value, now: i64) -> bool {
    if let Some(reset) = reset {
        return reset <= now;
    }
    let minutes = extra[name]["windowDurationMins"]
        .as_i64()
        .unwrap_or(if name == "weekly" { 1440 } else { 60 })
        .clamp(1, 1440);
    extra[name]["observedAtMs"]
        .as_i64()
        .is_none_or(|t| now.saturating_sub(t) >= minutes * 60000)
}

/// Merge each window separately. A delayed event may still add a missing window.
pub(crate) fn subscription_snapshot(
    existing: Option<&AccountQuota>,
    sub: &Value,
    now: i64,
) -> Option<AccountQuota> {
    let mut quota = existing.cloned().unwrap_or_default();
    let mut changed = false;
    let mut extra = quota
        .extra_usage
        .take()
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    for name in ["weekly", "window"] {
        let window = &sub[name];
        let Some(used) = window["used_percent"]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n))
        else {
            continue;
        };
        if extra[name]["observedAtMs"]
            .as_i64()
            .is_some_and(|t| t > now)
        {
            continue;
        }
        let reset = future_ms(&window["resets_at"], now);
        if !window["resets_at"].is_null() && reset.is_none() {
            continue;
        }
        let duration = window["window_duration_mins"]
            .as_u64()
            .filter(|v| (1..=44640).contains(v));
        let mut tier = AccountQuotaTier {
            name: name.into(),
            utilization: Some(used),
            resets_at: reset,
            source: Some("meta_responses".into()),
            ..Default::default()
        };
        if let Some(prev) = quota.tiers.iter_mut().find(|t| t.name == name) {
            if prev.resets_at.is_some_and(|r| r > now) && reset.is_none() {
                tier.resets_at = prev.resets_at;
            }
            let stale = window_stale(name, prev.resets_at, &extra, now);
            if !stale
                && (tier
                    .resets_at
                    .zip(prev.resets_at)
                    .is_some_and(|(new, old)| new < old)
                    || (tier.resets_at == prev.resets_at
                        && prev.utilization.is_some_and(|v| v > used)))
            {
                continue;
            }
            if !stale
                && *prev == tier
                && duration.is_none_or(|d| extra[name]["windowDurationMins"] == d)
            {
                continue;
            }
            *prev = tier;
        } else {
            quota.tiers.push(tier);
        }
        extra[name] = json!({"observedAtMs":now,"windowDurationMins":duration.or_else(||extra[name]["windowDurationMins"].as_u64())});
        changed = true;
    }
    if !changed {
        return None;
    }
    extra["source"] = json!("meta_responses");
    extra["observedAtMs"] = json!(now);
    quota.extra_usage = Some(extra);
    quota.success = true;
    Some(quota)
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(crate) struct BrowserFailure {
    pub status: u16,
    pub message: String,
}
impl BrowserFailure {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn muse_subscription_windows_do_not_regress_or_leak() {
        let first = json!({"tier":"private","weekly":{"used_percent":0,"resets_at":100},"window":{"used_percent":100,"resets_at":60,"window_duration_mins":15}});
        let initial = subscription_snapshot(None, &first, 10).unwrap();
        assert_eq!(initial.tiers[0].utilization, Some(0.0));
        assert_eq!(initial.tiers[1].utilization, Some(100.0));
        assert_eq!(
            initial.extra_usage.as_ref().unwrap()["window"]["windowDurationMins"],
            15
        );
        assert!(!serde_json::to_string(&initial).unwrap().contains("private"));
        assert!(subscription_snapshot(Some(&initial), &first, 11).is_none());
        for late in [
            json!({"used_percent":90,"resets_at":60}),
            json!({"used_percent":10,"resets_at":50}),
            json!({"used_percent":101}),
            json!({"resets_at":90}),
        ] {
            assert!(subscription_snapshot(Some(&initial), &json!({"window":late}), 12).is_none());
        }
        let next = subscription_snapshot(
            Some(&initial),
            &json!({"window":{"used_percent":1.5,"resets_at":90}}),
            60001,
        )
        .unwrap();
        assert_eq!(next.tiers[1].utilization, Some(1.5));
        let partial =
            subscription_snapshot(Some(&initial), &json!({"window":{"used_percent":0}}), 60001)
                .unwrap();
        assert_eq!(partial.tiers[1].utilization, Some(0.0));
        assert_eq!(partial.tiers[1].resets_at, None);
    }
    #[test]
    fn muse_catalog_only_lists_explicit_custom_models() {
        use super::super::providers::{
            request_filter::{FilterMode, RequestModelFilter},
            runtime::RuntimeModelPolicy,
        };
        let all = RuntimeModelPolicy::Passthrough {
            request_filter: None,
        };
        assert_eq!(code_catalog(&all).len(), 5);
        let fixed = RuntimeModelPolicy::Single {
            upstream_model: "custom".into(),
        };
        assert_eq!(code_catalog(&fixed), vec!["custom"]);
        assert_eq!(code_metadata("custom")["verification"], "unverified");
        let allow = RuntimeModelPolicy::Passthrough {
            request_filter: Some(RequestModelFilter {
                mode: FilterMode::Allowlist,
                models: vec!["custom".into(), "muse-spark-1.3".into()],
            }),
        };
        assert_eq!(code_catalog(&allow), vec!["muse-spark-1.3", "custom"]);
    }

    #[test]
    fn muse_undated_windows_expire_independently() {
        let q=subscription_snapshot(None,&json!({"weekly":{"used_percent":70},"window":{"used_percent":90,"window_duration_mins":5}}),10).unwrap();
        let update = json!({"window":{"used_percent":5}});
        assert!(subscription_snapshot(Some(&q), &update, 300009).is_none());
        let next = subscription_snapshot(Some(&q), &update, 300010).unwrap();
        let e = next.extra_usage.as_ref().unwrap();
        assert_eq!(e["weekly"]["observedAtMs"], 10);
        assert_eq!(next.tiers[1].utilization, Some(5.0));
        assert!(window_stale("window", None, e, 600010));
        assert!(!window_stale("weekly", None, e, 600010));
    }

    #[test]
    fn muse_errors_separate_burst_model_and_account_limits() {
        let e = MuseError::parse(
            &json!({"response":{"error":{"code":"429","message":"secret","resets_at":50}}}),
            None,
            Some("7"),
            100,
        );
        assert_eq!(
            (e.status, e.code, e.retry, e.reset),
            (429, "rate_limit_exceeded", Some(7), None)
        );
        assert!(!e.public().to_string().contains("secret"));
        let exhausted = MuseError::parse(
            &json!({"error":{"code":"subscription_quota_exhausted","resets_at":35}}),
            None,
            None,
            1000,
        );
        assert_eq!(
            (exhausted.status, exhausted.retry, exhausted.reset),
            (429, Some(34), Some(35000))
        );
        for code in ["model_not_found", "model_access_denied"] {
            let e = MuseError::parse(&json!({"error":{"code":code}}), None, None, 0);
            assert_eq!(e.code, "model_access_denied");
        }
        assert_ne!(
            MuseError::parse(&Value::Null, Some(404), None, 0).code,
            "model_access_denied"
        );
    }
}
