//! Devin CLI authorization and account identity protocol.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::SecondsFormat;
use prost::Message;
use rand::{rngs::OsRng, RngCore};
use reqwest::{header::HeaderValue, redirect::Policy, RequestBuilder, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;
use zeroize::Zeroizing;

use crate::domain::accounts::store::{
    quota_percent_from_tiers, AccountQuota, AccountQuotaTier, AccountRefreshUpdate,
    UpsertAccountInput,
};
use crate::domain::devin::{
    self,
    catalog::DevinCatalog,
    wire::{ClientMetadata, MetadataRequest},
};
use crate::domain::providers::model::ProviderType;
use crate::infra::http::{outbound_client_builder, read_response_body_limited};

mod status;

pub use status::{DevinPlan, DevinPlanStatus, DevinUserStatus};

pub use crate::domain::devin::DevinSession;

const RESPONSE_LIMIT: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum DevinAuthError {
    #[error("Devin authorization code is invalid")]
    InvalidCode,
    #[error("Devin session token is invalid")]
    InvalidToken,
    #[error("Devin device fingerprint is invalid")]
    InvalidFingerprint,
    #[error("Devin account response is missing its user ID")]
    MissingIdentity,
    #[error("Devin returned HTTP {0}")]
    Status(StatusCode),
    #[error("Devin authentication request failed")]
    Transport,
    #[error("Devin authentication response is malformed or too large")]
    InvalidResponse,
}

impl std::fmt::Debug for DevinAuthorization {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DevinAuthorization")
            .finish_non_exhaustive()
    }
}

pub struct DevinAuthorization {
    verifier: Zeroizing<String>,
    url: Url,
    state: String,
}

impl DevinAuthorization {
    pub fn new_manual() -> Self {
        let mut entropy = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(entropy.as_mut());
        let verifier = Zeroizing::new(URL_SAFE_NO_PAD.encode(entropy.as_ref()));
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut state = [0u8; 32];
        OsRng.fill_bytes(&mut state);
        let state = URL_SAFE_NO_PAD.encode(state);
        let mut url = Url::parse(devin::AUTHORIZE_URL).expect("fixed Devin authorize URL");
        url.query_pairs_mut()
            .append_pair("state", &state)
            .append_pair("prompt", "select_account")
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("cli_pkce_marker", "1");
        Self {
            verifier,
            url,
            state,
        }
    }

    pub(crate) fn state(&self) -> &str {
        &self.state
    }

    pub fn url(&self) -> &Url {
        &self.url
    }
}

#[derive(Deserialize)]
pub struct DevinIdentity {
    pub user_id: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default)]
    pub org_id: String,
}

pub struct DevinAuthClient {
    http: reqwest::Client,
    token_url: String,
    profile_url: String,
    status_url: String,
    catalog_url: String,
}

impl DevinAuthClient {
    pub fn new() -> Result<Self, DevinAuthError> {
        outbound_client_builder()
            .map_err(|_| DevinAuthError::Transport)?
            .redirect(Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map(|http| Self {
                http,
                token_url: devin::TOKEN_URL.into(),
                profile_url: devin::PROFILE_URL.into(),
                status_url: format!("{}{}", devin::RPC_ORIGIN, devin::STATUS_PATH),
                catalog_url: format!("{}{}", devin::RPC_ORIGIN, devin::CATALOG_PATH),
            })
            .map_err(|_| DevinAuthError::Transport)
    }

    pub async fn exchange(
        &self,
        authorization: DevinAuthorization,
        code: &str,
    ) -> Result<DevinSession, DevinAuthError> {
        #[derive(Deserialize)]
        struct TokenResponse {
            token: String,
        }
        let code = code.trim();
        if code.is_empty() || code.len() > 8192 || !code.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(DevinAuthError::InvalidCode);
        }
        let response: TokenResponse =
            read_json(self.http.post(&self.token_url).json(&serde_json::json!({
                "code": code,
                "code_verifier": authorization.verifier.as_str(),
            })))
            .await?;
        let token = Zeroizing::new(response.token);
        DevinSession::parse(&token).ok_or(DevinAuthError::InvalidToken)
    }

    pub async fn identity(&self, session: &DevinSession) -> Result<DevinIdentity, DevinAuthError> {
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", session.as_str()))
            .map_err(|_| DevinAuthError::InvalidToken)?;
        authorization.set_sensitive(true);
        let identity: DevinIdentity = read_json(
            self.http
                .get(&self.profile_url)
                .header(reqwest::header::AUTHORIZATION, authorization),
        )
        .await?;
        if identity.user_id.trim().is_empty() {
            return Err(DevinAuthError::MissingIdentity);
        }
        Ok(identity)
    }

    pub async fn user_status(
        &self,
        session: &DevinSession,
        fingerprint: &str,
    ) -> Result<DevinUserStatus, DevinAuthError> {
        let body = self
            .unary(&self.status_url, session, fingerprint, None)
            .await?;
        status::decode_response(&body)
    }

    pub(crate) async fn models(
        &self,
        session: &DevinSession,
        fingerprint: &str,
    ) -> Result<DevinCatalog, DevinAuthError> {
        let body = self
            .unary(
                &self.catalog_url,
                session,
                fingerprint,
                Some("connect-go/1.19.1 (go1.25.0)"),
            )
            .await?;
        DevinCatalog::from_wire(&body, crate::infra::time::now_ms() as i64)
            .map_err(|_| DevinAuthError::InvalidResponse)
    }

    async fn unary(
        &self,
        url: &str,
        session: &DevinSession,
        fingerprint: &str,
        user_agent: Option<&str>,
    ) -> Result<bytes::Bytes, DevinAuthError> {
        if !devin::valid_fingerprint(fingerprint) {
            return Err(DevinAuthError::InvalidFingerprint);
        }
        let request = MetadataRequest {
            metadata: ClientMetadata::new(session, fingerprint),
        };
        let mut req = self
            .http
            .post(url)
            .header(
                reqwest::header::AUTHORIZATION,
                session.connect_authorization(),
            )
            .header(reqwest::header::CONTENT_TYPE, "application/proto")
            .header(reqwest::header::ACCEPT, "*/*")
            .header("Connect-Protocol-Version", "1")
            .body(request.encode_to_vec());
        if let Some(value) = user_agent {
            req = req.header(reqwest::header::USER_AGENT, value);
        }
        let mut response = req.send().await.map_err(|_| DevinAuthError::Transport)?;
        if response.status() != StatusCode::OK {
            return Err(DevinAuthError::Status(response.status()));
        }
        read_response_body_limited(&mut response, status::RESPONSE_LIMIT)
            .await
            .map_err(|_| DevinAuthError::InvalidResponse)
    }

    #[cfg(test)]
    pub(crate) fn fixture_rpc_origin(mut self, origin: Option<&str>) -> Self {
        if let Some(origin) = origin {
            self.status_url = format!("{}{}", origin.trim_end_matches('/'), devin::STATUS_PATH);
            self.catalog_url = format!("{}{}", origin.trim_end_matches('/'), devin::CATALOG_PATH);
        }
        self
    }
}

pub(crate) fn new_device_fingerprint() -> String {
    let mut bytes = [0u8; 366];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub(crate) fn account_input(
    session: DevinSession,
    identity: DevinIdentity,
    fingerprint: String,
    status: Option<DevinUserStatus>,
    now_ms: i64,
) -> UpsertAccountInput {
    let id = devin::account_id(&identity.user_id, &identity.org_id);
    let email = status.as_ref().and_then(|v| v.email.clone());
    let update = status
        .map(|status| quota_update(status, now_ms, 60_000))
        .unwrap_or_default();
    UpsertAccountInput {
        id: Some(id.clone()),
        provider_type: ProviderType::DevinOAuth,
        email,
        access_token: Some(session.as_str().into()),
        refresh_token: None,
        id_token: None,
        token_type: None,
        api_key: None,
        extra_headers: None,
        scopes: Vec::new(),
        profile: Some(json!({
            "sub": id,
            "userId": identity.user_id,
            "organizationId": identity.org_id,
            "displayName": identity.user_name,
            "deviceFingerprint": fingerprint,
        })),
        raw: None,
        subscription_level: update.subscription_level,
        entitlement_status: None,
        quota_percent: update.quota_percent,
        quota: update.quota,
        quota_refreshed_at: update.quota_refreshed_at,
        quota_next_refresh_at: update.quota_next_refresh_at,
        expires_at: None,
        rate_limited_until: None,
        last_refresh_error: None,
    }
}

pub(crate) fn quota_update(
    status: DevinUserStatus,
    now_ms: i64,
    cooldown_ms: i64,
) -> AccountRefreshUpdate {
    let mut tiers = Vec::new();
    let mut level = None;
    let mut extra_usage = None;
    if let Some(plan) = status.plan_status {
        level = plan.plan.and_then(|p| p.name);
        let period_start = plan
            .plan_start
            .and_then(status::DevinPlanTimestamp::into_utc);
        let period_end = plan
            .plan_end
            .and_then(status::DevinPlanTimestamp::into_utc)
            .filter(|end| period_start.is_none_or(|start| start < *end));
        if period_start.is_some() || period_end.is_some() {
            extra_usage = Some(json!({"subscription": {
                "periodStartAt": period_start.map(|time| time.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
                "periodEndAt": period_end.map(|time| time.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            }}));
        }
        for (name, remaining, reset) in [
            ("daily", plan.daily_remaining_percent, plan.daily_reset_unix),
            (
                "weekly",
                plan.weekly_remaining_percent,
                plan.weekly_reset_unix,
            ),
        ] {
            if let Some(remaining) = remaining {
                tiers.push(AccountQuotaTier {
                    name: name.into(),
                    label: Some(if name == "daily" {
                        "Daily".into()
                    } else {
                        "Weekly".into()
                    }),
                    utilization: Some((100 - remaining) as f64 / 100.0),
                    used: Some((100 - remaining) as f64),
                    limit: Some(100.0),
                    unit: Some("percent".into()),
                    resets_at: reset
                        .filter(|value| *value > 0)
                        .and_then(|value| value.checked_mul(1000)),
                    source: Some("devin_user_status".into()),
                    ..Default::default()
                });
            }
        }
    }
    AccountRefreshUpdate {
        subscription_level: level,
        quota_percent: quota_percent_from_tiers(&tiers),
        quota: Some(AccountQuota {
            success: true,
            tiers,
            extra_usage,
            ..Default::default()
        }),
        quota_refreshed_at: Some(now_ms),
        quota_next_refresh_at: Some(now_ms.saturating_add(cooldown_ms)),
        ..Default::default()
    }
}

async fn read_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, DevinAuthError> {
    let mut response = request
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| DevinAuthError::Transport)?;
    if !response.status().is_success() {
        return Err(DevinAuthError::Status(response.status()));
    }
    let body = read_response_body_limited(&mut response, RESPONSE_LIMIT)
        .await
        .map_err(|_| DevinAuthError::InvalidResponse)?;
    serde_json::from_slice(&body).map_err(|_| DevinAuthError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_authorization_binds_challenge_to_private_verifier() {
        let authorization = DevinAuthorization::new_manual();
        let query: std::collections::BTreeMap<_, _> = authorization.url().query_pairs().collect();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(authorization.verifier.as_bytes()));
        assert_eq!(query["code_challenge"], challenge);
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["cli_pkce_marker"], "1");
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(query["state"].as_bytes())
                .unwrap()
                .len(),
            32
        );
        assert!(!authorization
            .url()
            .as_str()
            .contains(authorization.verifier.as_str()));
        assert_ne!(authorization.url(), DevinAuthorization::new_manual().url());
    }

    #[tokio::test]
    async fn exchange_identity_and_status_use_distinct_wire_contracts() {
        use axum::body::Bytes;
        use axum::http::HeaderMap;
        use axum::routing::{get, post};
        use axum::{Json, Router};
        use serde_json::{json, Value};

        let authorization = DevinAuthorization::new_manual();
        let expected_challenge = authorization
            .url()
            .query_pairs()
            .find(|(name, _)| name == "code_challenge")
            .unwrap()
            .1
            .into_owned();

        let app = Router::new()
            .route(
                "/token",
                post(
                    move |headers: HeaderMap, Json(body): Json<Value>| async move {
                        assert!(!headers.contains_key("authorization"));
                        assert_eq!(body["code"], "one-time-code");
                        assert_eq!(body.as_object().unwrap().len(), 2);
                        assert_eq!(
                            URL_SAFE_NO_PAD.encode(Sha256::digest(
                                body["code_verifier"].as_str().unwrap().as_bytes()
                            )),
                            expected_challenge
                        );
                        Json(json!({"token": "eyJfixture"}))
                    },
                ),
            )
            .route(
                "/self",
                get(|headers: HeaderMap| async move {
                    assert_eq!(
                        headers["authorization"],
                        "Bearer devin-session-token$eyJfixture"
                    );
                    Json(json!({"user_id": "user-1", "org_id": "org-1"}))
                }),
            )
            .route(
                "/status",
                post(|headers: HeaderMap, body: Bytes| async move {
                    assert_eq!(
                        headers["authorization"],
                        "Basic devin-session-token$eyJfixture-devin-session-token$eyJfixture"
                    );
                    assert_eq!(headers["content-type"], "application/proto");
                    assert_eq!(headers["connect-protocol-version"], "1");
                    let request = MetadataRequest::decode(body).unwrap();
                    assert_eq!(
                        request.metadata.session_token,
                        "devin-session-token$eyJfixture"
                    );
                    assert_eq!(request.metadata.fingerprint, "a".repeat(732));
                    vec![0x0a, 0x04, 0x6a, 0x02, 0x70, 0x00]
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut client = DevinAuthClient::new().unwrap();
        client.token_url = format!("{base}/token");
        client.profile_url = format!("{base}/self");
        client.status_url = format!("{base}/status");

        let session = client
            .exchange(authorization, "one-time-code")
            .await
            .unwrap();
        assert_eq!(client.identity(&session).await.unwrap().user_id, "user-1");
        let status = client
            .user_status(&session, &"a".repeat(732))
            .await
            .unwrap();
        assert_eq!(status.plan_status.unwrap().daily_remaining_percent, Some(0));
        server.abort();
    }

    #[test]
    fn session_token_preserves_existing_prefix_and_rejects_header_controls() {
        assert_eq!(
            DevinSession::parse(" eyJtest ").unwrap().as_str(),
            "devin-session-token$eyJtest"
        );
        assert_eq!(
            DevinSession::parse("devin-session-token$eyJtest")
                .unwrap()
                .as_str(),
            "devin-session-token$eyJtest"
        );
        assert!(DevinSession::parse("devin-session-token$").is_none());
        assert!(DevinSession::parse("token\r\nother").is_none());
    }
}
