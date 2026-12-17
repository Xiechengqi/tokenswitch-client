//! Account diagnostics for the fixed, public OpenAI API profile. No routing or quota decisions.
use super::runtime::{ProviderRuntimePlan, RuntimeAuthRef};
use http::HeaderMap;
use serde::Serialize;
use serde_json::Value;

pub(crate) const PROFILE: &str = "codex.openai_api_key";

pub(crate) fn generation(plan: &ProviderRuntimePlan) -> Option<u64> {
    if plan.provider_key.app != super::model::AppKind::Codex
        || plan.profile_id.as_str() != PROFILE
        || plan.driver_id.as_str() != "http.openai_responses"
        || !matches!(
            plan.endpoint.trim_end_matches('/'),
            "https://api.openai.com" | "https://api.openai.com/v1"
        )
    {
        return None;
    }
    match plan.auth_ref {
        RuntimeAuthRef::StaticCredential {
            credential_generation,
            ..
        } => Some(credential_generation),
        _ => None,
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Signals {
    pub catalog: Option<Catalog>,
    pub inference: Option<Event>,
    pub billing: Option<Event>,
    pub organization_hint: Option<String>,
    pub models: Vec<ModelLimits>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Catalog {
    pub at: i64,
    pub status: &'static str,
    pub count: Option<usize>,
    pub model: String,
    pub visible: Option<bool>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Event {
    pub at: i64,
    pub status: &'static str,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelLimits {
    model: String,
    at: i64,
    processing_ms: Option<u64>,
    limits: Vec<Window>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    kind: &'static str,
    limit: Option<u64>,
    remaining: Option<u64>,
    reset_at: Option<i64>,
}

fn duration_ms(mut text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 48 {
        return None;
    }
    let mut sum = 0.0;
    while !text.is_empty() {
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let number = text[..end].parse::<f64>().ok()?;
        text = &text[end..];
        let (unit, scale) = [
            ("ms", 1.),
            ("s", 1000.),
            ("m", 60000.),
            ("h", 3600000.),
            ("d", 86400000.),
        ]
        .into_iter()
        .find(|(unit, _)| text.starts_with(unit))?;
        sum += number * scale;
        text = &text[unit.len()..];
    }
    (sum <= 604800000.).then(|| sum.ceil() as i64)
}

pub(crate) fn organization_hint(headers: &HeaderMap) -> Option<String> {
    let id = headers.get("openai-organization")?.to_str().ok()?;
    if !(7..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
    {
        return None;
    }
    Some(format!("…{}", &id[id.len() - 5..]))
}

fn billing_error(code: &str) -> Option<&'static str> {
    [
        "credit_balance_exhausted",
        "insufficient_quota",
        "api_key_spend_limit_exceeded",
        "project_spend_limit_exceeded",
        "organization_spend_limit_exceeded",
        "organization_usage_limit_exceeded",
        "billing_hard_limit_reached",
    ]
    .into_iter()
    .find(|v| *v == code)
}

fn known_error(code: &str) -> Option<&'static str> {
    billing_error(code).or_else(|| {
        [
            "invalid_api_key",
            "rate_limit_exceeded",
            "slow_down",
            "model_not_found",
            "insufficient_permissions",
        ]
        .into_iter()
        .find(|v| *v == code)
    })
}

// Never retain an upstream body, free-form message or unknown error code.
fn classify(status: u16, body: &[u8]) -> Option<&'static str> {
    if !body.is_empty() && body.len() <= 65536 {
        if let Ok(value) = serde_json::from_slice::<Value>(body) {
            let error = value
                .get("error")
                .or_else(|| value.pointer("/response/error"))
                .unwrap_or(&value);
            for code in ["code", "type"]
                .iter()
                .filter_map(|k| error.get(k)?.as_str())
            {
                if let Some(known) = known_error(code) {
                    return Some(known);
                }
            }
        }
    }
    match status {
        401 => Some("unauthorized"),
        403 => Some("forbidden"),
        429 => Some("too_many_requests"),
        200..=299 => Some("ok"),
        _ => None,
    }
}

impl Signals {
    pub(crate) fn terminal(&mut self, at: i64, code: Option<&str>) {
        let status = match code {
            Some(code) => known_error(code),
            None => Some("ok"),
        };
        self.record(at, status);
    }
    fn record(&mut self, at: i64, status: Option<&'static str>) {
        if let Some(code) = status {
            let event = Event { at, status: code };
            if billing_error(code).is_some() {
                self.billing = Some(event.clone());
            }
            if code == "ok" {
                self.billing = None;
            }
            self.inference = Some(event);
        }
    }
    pub(crate) fn observe(
        &mut self,
        at: i64,
        model: Option<&str>,
        headers: &HeaderMap,
        status: u16,
        body: &[u8],
    ) {
        self.record(at, classify(status, body));
        if let Some(hint) = organization_hint(headers) {
            self.organization_hint = Some(hint);
        }
        let Some(model) = model.filter(|m| {
            !m.is_empty()
                && m.len() <= 128
                && !m.starts_with("sk-")
                && m.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-.:_/".contains(&b))
        }) else {
            return;
        };
        let read = |key: &str| headers.get(key)?.to_str().ok();
        let processing_ms = read("openai-processing-ms").and_then(|s| s.parse::<u64>().ok());
        let limits: Vec<_> = ["requests", "tokens", "project-tokens"]
            .into_iter()
            .filter_map(|kind| {
                let field = |name: &str| read(&format!("x-ratelimit-{name}-{kind}"));
                let limit = field("limit").and_then(|s| s.parse().ok());
                let remaining = field("remaining").and_then(|s| s.parse().ok());
                let reset_at = field("reset")
                    .and_then(duration_ms)
                    .and_then(|ms| at.checked_add(ms));
                (limit.is_some() || remaining.is_some() || reset_at.is_some()).then_some(Window {
                    kind,
                    limit,
                    remaining,
                    reset_at,
                })
            })
            .collect();
        if limits.is_empty() && processing_ms.is_none() {
            return;
        }
        self.models.retain(|r| r.model != model);
        self.models.insert(
            0,
            ModelLimits {
                model: model.to_owned(),
                at,
                processing_ms,
                limits,
            },
        );
        self.models.truncate(12);
    }

    pub(crate) fn current(&self, now: i64) -> Self {
        let mut out = self.clone();
        out.models.retain(|row| now - row.at < 15 * 60000);
        for row in &mut out.models {
            row.limits
                .retain(|w| w.reset_at.unwrap_or(row.at + 60000) > now);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_windows_are_scoped_safe_and_expire() {
        let mut h = HeaderMap::new();
        h.insert("openai-organization", "org-123456789".parse().unwrap());
        h.insert(
            "x-ratelimit-remaining-project-tokens",
            "500".parse().unwrap(),
        );
        h.insert("x-ratelimit-reset-project-tokens", "6m0s".parse().unwrap());
        let mut s = Signals::default();
        for i in 0..20 {
            s.observe(1000, Some(&format!("model-{i}")), &h, 200, b"");
        }
        assert_eq!(s.models.len(), 12);
        assert_eq!(s.organization_hint.as_deref(), Some("…56789"));
        assert_eq!(s.models[0].limits[0].reset_at, Some(361000));
        assert!(s.current(361000).models[0].limits.is_empty());
        assert!(s.current(1000000).models.is_empty());
        assert_eq!(duration_ms("1.23s50ms"), Some(1280));
        for bad in ["", "1e3s", "-1s", "100d", "1m0", "1.1.1s"] {
            assert_eq!(duration_ms(bad), None);
        }
    }
    #[test]
    fn transient_limits_are_not_credit_exhaustion() {
        let mut s = Signals::default();
        let h = HeaderMap::new();
        s.observe(
            1,
            None,
            &h,
            429,
            br#"{"error":{"code":"credit_balance_exhausted","message":"secret"}}"#,
        );
        s.observe(2, None, &h, 429, br#"{"error":{"type":"slow_down"}}"#);
        assert_eq!(
            s.billing.as_ref().unwrap().status,
            "credit_balance_exhausted"
        );
        assert_eq!(s.inference.as_ref().unwrap().status, "slow_down");
        assert!(!serde_json::to_string(&s).unwrap().contains("secret"));
        s.observe(3, None, &h, 200, b"");
        assert!(s.billing.is_none());
        assert_eq!(classify(429, b""), Some("too_many_requests"));
        assert_eq!(
            classify(403, br#"{"error":{"code":"project_spend_limit_exceeded"}}"#),
            Some("project_spend_limit_exceeded")
        );
    }
}
