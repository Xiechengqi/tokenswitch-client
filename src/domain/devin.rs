use http::HeaderValue;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::domain::accounts::store::{Account, UpsertAccountInput};
use crate::domain::providers::model::ProviderType;

pub(crate) const MAX_RETRY_SECONDS: u64 = 8 * 24 * 60 * 60;

pub(crate) mod catalog;
pub(crate) mod wire;

pub(crate) const AUTHORIZE_URL: &str = "https://app.devin.ai/auth/cli/continue";
pub(crate) const TOKEN_URL: &str = "https://api.devin.ai/auth/cli/token";
pub(crate) const PROFILE_URL: &str = "https://api.devin.ai/v3/self";
pub(crate) const RPC_ORIGIN: &str = "https://server.codeium.com";
pub(crate) const CHAT_PATH: &str = "/exa.api_server_pb.ApiServerService/GetChatMessage";
pub(crate) const STATUS_PATH: &str = "/exa.seat_management_pb.SeatManagementService/GetUserStatus";
pub(crate) const CATALOG_PATH: &str = "/exa.api_server_pb.ApiServerService/GetCliModelConfigs";

const SESSION_PREFIX: &str = "devin-session-token$";

pub struct DevinSession(Zeroizing<String>);

impl DevinSession {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let raw = input.strip_prefix(SESSION_PREFIX).unwrap_or(input);
        if raw.is_empty() || raw.len() > 8192 || !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
            return None;
        }
        let token = if input.starts_with("eyJ") {
            format!("{SESSION_PREFIX}{input}")
        } else {
            input.to_owned()
        };
        Some(Self(Zeroizing::new(token)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn connect_authorization(&self) -> HeaderValue {
        let token = self.as_str();
        let mut header = HeaderValue::from_str(&format!("Basic {token}-{token}"))
            .expect("validated ASCII Devin credential");
        header.set_sensitive(true);
        header
    }
}

pub(crate) fn valid_fingerprint(value: &str) -> bool {
    value.len() == 732 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn account_fingerprint(account: &Account) -> Option<&str> {
    account
        .profile
        .as_ref()?
        .get("deviceFingerprint")?
        .as_str()
        .filter(|value| valid_fingerprint(value))
}

pub(crate) fn account_session(account: &Account) -> Option<DevinSession> {
    if account.provider_type != ProviderType::DevinOAuth || account.needs_relogin {
        return None;
    }
    DevinSession::parse(account.access_token.as_deref()?)
}

pub(crate) fn plan_period_end_at(account: &Account) -> Option<&str> {
    if account.provider_type != ProviderType::DevinOAuth || account.needs_relogin {
        return None;
    }
    let quota = account.quota.as_ref().filter(|quota| quota.success)?;
    let end = quota
        .extra_usage
        .as_ref()?
        .pointer("/subscription/periodEndAt")?
        .as_str()?;
    chrono::DateTime::parse_from_rfc3339(end).ok()?;
    Some(end)
}

pub(crate) fn account_id(user_id: &str, org_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"tokenswitch:devin:account:v1\0");
    for component in [user_id, org_id] {
        digest.update((component.len() as u64).to_be_bytes());
        digest.update(component.as_bytes());
    }
    format!("devin-{}", hex::encode(&digest.finalize()[..20]))
}

pub(crate) fn validate_account_input(input: &UpsertAccountInput) -> Result<(), String> {
    let profile = input.profile.as_ref();
    let field = |name| profile.and_then(|p| p.get(name)).and_then(|v| v.as_str());
    let user_id = field("userId").filter(|value| !value.is_empty());
    let org_id = field("organizationId");
    let id = user_id.zip(org_id).map(|(user, org)| account_id(user, org));
    if id.is_none()
        || id.as_deref() != input.id.as_deref()
        || id.as_deref() != field("sub")
        || !field("deviceFingerprint").is_some_and(valid_fingerprint)
        || input
            .access_token
            .as_deref()
            .and_then(DevinSession::parse)
            .is_none()
        || input.refresh_token.is_some()
        || input.id_token.is_some()
        || input.api_key.is_some()
        || input.extra_headers.is_some()
        || input.expires_at.is_some()
    {
        return Err("Devin requires a verified session with a stable user and organization".into());
    }
    Ok(())
}
