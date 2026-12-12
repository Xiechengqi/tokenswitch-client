//! Public catalog and credential formats for the two independent Muse services.
pub const CODE_MODELS: &[&str] = &[
    "muse-spark-1.3",
    "muse-spark-1.2",
    "muse-wonder-1.0",
    "muse-wonder-full-1.0",
    "muse-ember-1.1",
];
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

pub fn subscription_quota(error: &serde_json::Value) -> bool {
    let message = error["message"].as_str().unwrap_or("").to_ascii_lowercase();
    let code = error["code"].as_str().unwrap_or("").to_ascii_lowercase();
    message.contains("subscription quota")
        || message.contains("quota exhausted")
        || code.contains("quota")
        || (code == "rate_limit_exceeded" && error["resets_at"].is_number())
}

pub fn quota_reset_ms(body: &[u8], now: i64) -> Option<i64> {
    let json: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = &json["error"];
    if !subscription_quota(error) {
        return None;
    }
    error["resets_at"]
        .as_i64()?
        .checked_mul(1000)
        .filter(|time| *time > now)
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
