//! Operator-provided SOLO probe receipts. Never deserialize a receipt from
//! a provider option, an API request, or an upstream directory field.
use super::*;
use std::collections::BTreeSet;

pub(crate) const AGENT: &str = "solo_agent_remote";
pub(crate) const GROUPS_PATH: &str = "/api/remote/v1/models";
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Function {
    #[default]
    SoloWorkLite,
    SoloAgentRemote,
}
impl Function {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::SoloWorkLite => TRAE_FUNCTION,
            Self::SoloAgentRemote => AGENT,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Admission {
    pub function: Function,
    pub lines: bool,
    pub images: bool,
    pub expires_at: i64,
    pub omit_config_name: bool,
    pub stable_session: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub binding: String,
    pub model: String,
    pub function: Function,
    pub row_sha256: String,
    pub observed_at_ms: i64,
    pub lines: bool,
    pub images: bool,
    pub stream_sha256: String,
    // Optional operator evidence for paired probes on this exact row.
    // Existing receipts grant neither wire exception.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omit_config_name_pair_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable_session_pair_sha256: Option<String>,
}

pub(crate) fn binding(profile: &TraeAccountProfile, account_id: &str, generation: u64) -> String {
    let mut hash = Sha256::new();
    for part in [
        "trae-solo-probe-v1",
        TRAE_AGENT_ORIGIN,
        TRAE_CHAT_PATH,
        TRAE_MODEL_DETAIL_PATH,
        GROUPS_PATH,
        TRAE_IDE_VERSION,
        TRAE_IDE_VERSION_CODE,
        TRAE_APP_ID,
        TRAE_DEVICE_BRAND,
        TRAE_OS_VERSION,
        account_id,
        &generation.to_string(),
    ]
    .into_iter()
    .chain(profile.stable_identity_components())
    {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hex::encode(hash.finalize())
}

pub(crate) fn row_digest(row: &Value) -> String {
    hex::encode(Sha256::digest(row.to_string().as_bytes()))
}

pub(crate) fn admitted(input: &str, binding: &str, now: i64) -> Vec<Receipt> {
    if input.len() > 65536 {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_str::<Vec<Receipt>>(input) else {
        return Vec::new();
    };
    if rows.len() > 128 {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut accepted = Vec::new();
    for row in rows {
        if row.binding != binding
            || row.observed_at_ms > now
            || row.observed_at_ms.saturating_add(DAY_MS) <= now
        {
            continue;
        }
        if row.omit_config_name_pair_sha256.is_some() && row.function != Function::SoloAgentRemote {
            return Vec::new();
        }
        if validate_raw_model_name(&row.model).is_err()
            || !seen.insert(row.model.to_ascii_lowercase())
            || [&row.stream_sha256, &row.row_sha256]
                .into_iter()
                .chain(row.omit_config_name_pair_sha256.as_ref())
                .chain(row.stable_session_pair_sha256.as_ref())
                .any(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Vec::new();
        }
        accepted.push(row);
    }
    accepted
}
impl Receipt {
    pub(crate) fn for_row(&self, row: &Value) -> Option<Admission> {
        if row_digest(row) != self.row_sha256 {
            return None;
        }
        Some(Admission {
            function: self.function,
            lines: self.lines,
            images: self.images,
            expires_at: self.observed_at_ms.saturating_add(DAY_MS),
            omit_config_name: self.function == Function::SoloAgentRemote
                && self.omit_config_name_pair_sha256.is_some(),
            stable_session: self.stable_session_pair_sha256.is_some(),
        })
    }
}

pub(crate) struct Directory {
    pub base: Value,
    pub groups: Option<Value>,
    pub receipts: Vec<Receipt>,
}

pub(crate) fn agent_rows(groups: &Value) -> Result<&[Value], String> {
    let mut list = groups
        .pointer("/data/list")
        .and_then(Value::as_array)
        .ok_or("incomplete Trae SOLO groups")?
        .iter()
        .filter(|group| group["function"] == AGENT);
    let rows = list
        .next()
        .and_then(|group| group["models"].as_array())
        .ok_or("missing Trae SOLO agent group")?;
    if list.next().is_some() || rows.len() > 256 {
        return Err("ambiguous Trae SOLO groups".into());
    }
    let mut seen = BTreeSet::new();
    for row in rows {
        let id = row["name"].as_str().ok_or("missing SOLO group model")?;
        validate_raw_model_name(id)?;
        if !seen.insert(id.to_ascii_lowercase()) {
            return Err("duplicate Trae SOLO group model".into());
        }
    }
    Ok(rows)
}
