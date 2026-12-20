//! Meta device authorization and exchange of the account grant for a Muse inference key.
use std::{collections::HashMap, sync::Arc, time::Duration};

use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::refresh::AccountRefreshFailure;
use crate::domain::accounts::{
    oauth::OAuthErrorKind,
    store::{Account, AccountRefreshUpdate, UpsertAccountInput},
};

const AUTHORIZE: &str = "https://auth.meta.com/oidc/device/authorization/";
const TOKEN: &str = "https://auth.meta.com/oidc/device/token/";
pub(crate) const KEY: &str = "https://api.meta.ai/muse-code/key";
const CLIENT_ID: &str = "1031625952748946";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// Only the local handle leaves the server. The upstream code and grant stay in this flow.
pub(crate) struct DeviceFlow {
    code: Zeroizing<String>,
    pub expires_ms: i64,
    pub next_poll_ms: i64,
    interval: i64,
    pub pending_reason: &'static str,
    transient_delay: i64,
    pub completed: Option<UpsertAccountInput>,
}

#[derive(Default)]
pub(crate) struct DeviceFlows {
    pending: HashMap<String, (i64, Arc<Mutex<DeviceFlow>>)>,
}

impl std::fmt::Debug for DeviceFlows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceFlows")
            .field("pending", &self.pending.len())
            .finish()
    }
}

impl DeviceFlows {
    pub fn insert(&mut self, id: String, flow: DeviceFlow, now: i64) -> bool {
        self.pending.retain(|_, (expiry, _)| *expiry > now);
        if self.pending.len() >= 128 {
            return false;
        }
        self.pending
            .insert(id, (flow.expires_ms, Arc::new(Mutex::new(flow))));
        true
    }

    pub fn get(&mut self, id: &str, now: i64) -> Option<Arc<Mutex<DeviceFlow>>> {
        self.pending.retain(|_, (expiry, _)| *expiry > now);
        self.pending.get(id).map(|(_, flow)| Arc::clone(flow))
    }

    pub fn remove(&mut self, id: &str) {
        self.pending.remove(id);
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Deserialize)]
struct DeviceReceipt {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: u64,
    interval: Option<u64>,
}

fn internal(message: &'static str) -> AccountRefreshFailure {
    AccountRefreshFailure::bad_gateway(message)
}

async fn request(
    req: RequestBuilder,
) -> Result<(StatusCode, Value, Option<i64>), AccountRefreshFailure> {
    let mut res = req
        .header("Accept", "application/json")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| internal("Muse authorization service is unreachable"))?;
    let status = res.status();
    let bytes = crate::infra::http::read_response_body_limited(&mut res, 128 * 1024)
        .await
        .map_err(|_| internal("invalid Muse authorization response size"))?;
    let body = if status.is_success() {
        serde_json::from_slice(&bytes)
            .map_err(|_| internal("invalid Muse authorization response"))?
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Ok((
        status,
        body,
        super::refresh::parse_retry_after_ms(res.headers()),
    ))
}

fn denied(status: StatusCode) -> AccountRefreshFailure {
    let (kind, msg) = match status {
        StatusCode::UNAUTHORIZED => (
            OAuthErrorKind::InvalidGrant,
            "Muse device authorization has expired or was revoked",
        ),
        StatusCode::FORBIDDEN | StatusCode::PAYMENT_REQUIRED => (
            OAuthErrorKind::AccessDenied,
            "Muse subscription access was denied",
        ),
        StatusCode::TOO_MANY_REQUESTS => (
            OAuthErrorKind::RateLimited,
            "Muse authorization service is rate limited",
        ),
        _ => return internal("Muse authorization service rejected the request"),
    };
    AccountRefreshFailure {
        status_code: status.as_u16(),
        upstream_status: Some(status.as_u16()),
        message: msg.into(),
        kind,
        retryable: status == StatusCode::TOO_MANY_REQUESTS,
        retry_after_ms: None,
        immediate_relogin: status == StatusCode::UNAUTHORIZED,
        outcome_unknown: false,
        endpoint_fallback_safe: false,
    }
}

fn verification_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| {
                host == "meta.com"
                    || host.ends_with(".meta.com")
                    || host == "meta.ai"
                    || host.ends_with(".meta.ai")
            })
    })
}

pub(crate) async fn start(
    client: &Client,
    now: i64,
) -> Result<(DeviceCode, DeviceFlow), AccountRefreshFailure> {
    start_at(client, now, AUTHORIZE).await
}
async fn start_at(
    client: &Client,
    now: i64,
    authorize: &str,
) -> Result<(DeviceCode, DeviceFlow), AccountRefreshFailure> {
    let (status, body, _) =
        request(client.post(authorize).form(&[("client_id", CLIENT_ID)])).await?;
    if !status.is_success() {
        return Err(denied(status));
    }
    let r: DeviceReceipt = serde_json::from_value(body)
        .map_err(|_| internal("incomplete Muse device authorization"))?;
    if r.device_code.is_empty()
        || r.user_code.is_empty()
        || r.expires_in == 0
        || !verification_url(&r.verification_uri)
    {
        return Err(internal("invalid Muse device authorization"));
    }
    let id = Uuid::new_v4().to_string();
    let expires = r.expires_in.min(1800) as i64;
    let interval = r.interval.unwrap_or(5).clamp(1, 300) as i64;
    let view = DeviceCode {
        device_code: id,
        user_code: r.user_code,
        verification_uri: r.verification_uri,
        verification_uri_complete: r.verification_uri_complete.filter(|u| verification_url(u)),
        expires_in: expires as u64,
        interval: interval as u64,
    };
    Ok((
        view,
        DeviceFlow {
            code: Zeroizing::new(r.device_code),
            expires_ms: now + 1000 * expires,
            next_poll_ms: now + 1000 * interval,
            interval,
            pending_reason: "authorization_pending",
            transient_delay: 0,
            completed: None,
        },
    ))
}

fn nonempty(v: Option<&Value>) -> Option<&str> {
    v?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn device_token(account: &Account) -> Option<&str> {
    nonempty(account.raw.as_ref()?.get("museDeviceAccessToken"))
}

pub(crate) fn can_mint(account: &Account, now: i64) -> bool {
    !account
        .profile
        .as_ref()
        .is_some_and(|p| p["deviceRevoked"] == true)
        && device_token(account).is_some_and(|s| s.starts_with("dca:"))
        && device_expiry(account).is_none_or(|expiry| expiry > now)
}
pub(crate) fn device_expiry(account: &Account) -> Option<i64> {
    account.raw.as_ref()?["museDeviceExpiresAtMs"].as_i64()
}

async fn mint_at(
    client: &Client,
    endpoint: &str,
    dca: &str,
) -> Result<AccountRefreshUpdate, AccountRefreshFailure> {
    let (status, body, retry_after_ms) = request(
        client
            .post(endpoint)
            .bearer_auth(dca)
            .json(&json!({"dca_token":dca})),
    )
    .await?;
    if !status.is_success() {
        let mut failure = denied(status);
        if status == StatusCode::FORBIDDEN
            && body["is_subs_active"] != false
            && body["require_payment"] != true
            && crate::domain::muse::MuseError::parse(&body, Some(403), None, 0).code
                != "subscription_required"
        {
            failure.kind = OAuthErrorKind::ProviderRejected;
            failure.message = "Muse key issuance was denied".into();
        }
        failure.retry_after_ms = retry_after_ms;
        return Err(failure);
    }
    if body["is_subs_active"] == false
        || body["require_payment"] == true && nonempty(body.get("api_key")).is_none()
    {
        return Err(denied(StatusCode::PAYMENT_REQUIRED));
    }
    let key = nonempty(body.get("api_key"))
        .filter(|s| !s.starts_with("dca:") && !s.chars().any(char::is_whitespace))
        .ok_or_else(|| internal("Muse subscription key is missing"))?;
    let tier = nonempty(body.get("subs_tier_name")).map(str::to_owned);
    Ok(AccountRefreshUpdate {
        profile: Some(
            json!({"source":"muse_code_key","observedAtMs":crate::infra::time::now_ms() as i64}),
        ),
        access_token: Some(key.into()),
        email: nonempty(body.get("user_email")).map(str::to_owned),
        entitlement_status: Some(
            if body["is_subs_active"] == true {
                "active"
            } else {
                "unknown"
            }
            .into(),
        ),
        clear_subscription_level: tier.is_none(),
        subscription_level: tier,
        ..Default::default()
    })
}

pub(crate) async fn refresh(
    client: &Client,
    account: &Account,
    now: i64,
) -> Result<AccountRefreshUpdate, AccountRefreshFailure> {
    if account.entitlement_status.as_deref() == Some("pending_key") {
        if let Some(delay) = account
            .profile
            .as_ref()
            .and_then(|p| p["nextMintAtMs"].as_i64())
            .map(|v| v.saturating_sub(now))
            .filter(|d| *d > 0)
        {
            let mut failure = denied(StatusCode::TOO_MANY_REQUESTS);
            failure.retry_after_ms = Some(delay);
            return Err(failure);
        }
    }
    if !can_mint(account, now) {
        return Err(denied(StatusCode::UNAUTHORIZED));
    }
    let dca = device_token(account).ok_or_else(|| denied(StatusCode::UNAUTHORIZED))?;
    let endpoint = KEY;
    #[cfg(test)]
    let endpoint = account
        .raw
        .as_ref()
        .and_then(|raw| raw["testMuseMintUrl"].as_str())
        .unwrap_or(endpoint);
    mint_at(client, endpoint, dca).await
}

/// Saves a completed grant before yielding back to the HTTP handler; a failed local commit can be retried.
pub(crate) async fn poll(
    client: &Client,
    flow: &mut DeviceFlow,
    now: i64,
) -> Result<Option<UpsertAccountInput>, AccountRefreshFailure> {
    poll_at(client, flow, now, TOKEN, KEY).await
}
async fn poll_at(
    client: &Client,
    flow: &mut DeviceFlow,
    now: i64,
    token: &str,
    key: &str,
) -> Result<Option<UpsertAccountInput>, AccountRefreshFailure> {
    if flow.expires_ms <= now {
        return Err(denied(StatusCode::UNAUTHORIZED));
    }
    if let Some(input) = &flow.completed {
        return Ok(Some(input.clone()));
    }
    if flow.next_poll_ms > now {
        return Ok(None);
    }
    let started = std::time::Instant::now();
    flow.next_poll_ms = now + 1000 * flow.interval;
    let reply = request(client.post(token).form(&[
        ("client_id", CLIENT_ID),
        ("device_code", flow.code.as_str()),
        ("grant_type", DEVICE_GRANT),
    ]))
    .await;
    // The interval and Retry-After start at the response, including a slow
    // network failure. Keep the original device authorization deadline.
    let received = now.saturating_add(started.elapsed().as_millis() as i64);
    if received >= flow.expires_ms {
        return Err(denied(StatusCode::UNAUTHORIZED));
    }
    flow.next_poll_ms = received.saturating_add(1000 * flow.interval);
    let (status, body, retry) = reply.unwrap_or((StatusCode::BAD_GATEWAY, Value::Null, None));
    if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
        flow.pending_reason = if status.as_u16() == 429 {
            "rate_limited"
        } else {
            "temporarily_unavailable"
        };
        flow.transient_delay = (flow.transient_delay * 2).clamp(2, 60);
        flow.next_poll_ms = received.saturating_add(
            retry
                .unwrap_or(0)
                .max(1000 * flow.interval.max(flow.transient_delay)),
        );
        return Ok(None);
    }
    flow.transient_delay = 0;
    flow.pending_reason = "authorization_pending";
    if !status.is_success() || body.get("error").is_some() {
        match nonempty(body.get("error")) {
            Some("authorization_pending") => return Ok(None),
            Some("slow_down") => {
                flow.pending_reason = "slow_down";
                flow.interval = (flow.interval + 5).min(300);
                flow.next_poll_ms = received.saturating_add(flow.interval * 1000);
                return Ok(None);
            }
            Some("access_denied") => {
                return Err(AccountRefreshFailure {
                    message: "Muse device authorization was declined".into(),
                    ..denied(StatusCode::FORBIDDEN)
                })
            }
            Some("expired_token" | "invalid_grant") => {
                return Err(denied(StatusCode::UNAUTHORIZED))
            }
            _ => return Err(denied(status)),
        }
    }
    let dca = nonempty(body.get("access_token"))
        .filter(|s| s.starts_with("dca:"))
        .ok_or_else(|| internal("invalid Muse device grant"))?;
    let expiry = body["expires_in"]
        .as_i64()
        .filter(|v| *v > 0)
        .map(|v| now.saturating_add(v.saturating_mul(1000)))
        .or_else(|| {
            body["expires_at"]
                .as_i64()
                .filter(|v| *v > 0)
                .and_then(|v| v.checked_mul(1000))
        });
    let mut input: UpsertAccountInput = serde_json::from_value(json!({
        "id":Uuid::new_v4().to_string(), "providerType":"muse_oauth","entitlementStatus":"pending_key",
        "raw":{"museDeviceAccessToken":dca,"museDeviceExpiresAtMs":expiry}
    })).map_err(|_| internal("could not construct Muse account"))?;
    // The device code may already be spent if the HTTP poller disconnects during issuance.
    flow.completed = Some(input.clone());
    match mint_at(client, key, dca).await {
        Ok(update) => {
            input.access_token = update.access_token;
            input.email = update.email;
            input.subscription_level = update.subscription_level;
            input.entitlement_status = update.entitlement_status;
            input.profile = update.profile;
        }
        Err(failure) if failure.immediate_relogin => {
            flow.completed = None;
            return Err(failure);
        }
        Err(failure) if failure.kind == OAuthErrorKind::AccessDenied => {
            input.entitlement_status = Some("subscription_required".into());
        }
        Err(failure) if failure.kind == OAuthErrorKind::ProviderRejected => {
            input.entitlement_status = Some("issuance_denied".into());
        }
        Err(error) => {
            let failed_at = now.saturating_add(started.elapsed().as_millis() as i64);
            input.profile = Some(json!({"source":"muse_code_key","observedAtMs":failed_at,
                "nextMintAtMs":failed_at.saturating_add(error.retry_after_ms.unwrap_or(5000).max(1000))}));
        }
    }
    flow.completed = Some(input.clone());
    Ok(Some(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::HeaderMap, routing::post, Form, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[tokio::test]
    async fn muse_device_poll_slowdown_grant_and_pending_mint() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let router=Router::new().route("/device",post(|Form(f):Form<HashMap<String,String>>|async move{
            assert_eq!(f["client_id"],CLIENT_ID);
            Json(json!({"device_code":"private-code","user_code":"ABCD","verification_uri":"https://auth.meta.com/device","expires_in":120,"interval":1}))
        })).route("/token",post(move |Form(f):Form<HashMap<String,String>>|{
            let n=count.fetch_add(1,Ordering::SeqCst);async move{
                assert_eq!(f["device_code"],"private-code");
                if n==0 {(StatusCode::BAD_REQUEST,Json(json!({"error":"slow_down"})))}else{(StatusCode::OK,Json(json!({"access_token":"dca:fixture","expires_in":300})))}
            }
        })).route("/key",post(|h:HeaderMap,Json(doc):Json<Value>| async move{
            assert_eq!(h["authorization"],"Bearer dca:fixture");assert_eq!(doc["dca_token"],"dca:fixture");StatusCode::SERVICE_UNAVAILABLE
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let http = crate::infra::http::direct_client_builder().build().unwrap();
        let (public, mut flow) = start_at(&http, 0, &format!("{origin}/device"))
            .await
            .unwrap();
        assert!(!serde_json::to_string(&public)
            .unwrap()
            .contains("private-code"));
        let token = format!("{origin}/token");
        let key = format!("{origin}/key");
        for time in [100, 1000, 6500] {
            assert!(poll_at(&http, &mut flow, time, &token, &key)
                .await
                .unwrap()
                .is_none());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let next = flow.next_poll_ms;
        assert!(next >= 7000);
        let account = poll_at(&http, &mut flow, next, &token, &key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(account.entitlement_status.as_deref(), Some("pending_key"));
        assert!(account.access_token.is_none());
        assert_eq!(account.raw.unwrap()["museDeviceExpiresAtMs"], next + 300000);
        assert_eq!(
            poll_at(&http, &mut flow, next + 1, &token, &key)
                .await
                .unwrap()
                .unwrap()
                .id,
            account.id
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(poll_at(&http, &mut flow, 120000, &token, &key)
            .await
            .is_err());
        task.abort();
    }
    #[tokio::test]
    async fn muse_transient_poll_preserves_handle_and_honors_retry_after() {
        use axum::response::IntoResponse;
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = Router::new()
            .route(
                "/token",
                post(move || {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    async move {
                        match n {
                            0 => StatusCode::BAD_GATEWAY.into_response(),
                            1 => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "11")])
                                .into_response(),
                            _ => Json(json!({"access_token":"dca:grant"})).into_response(),
                        }
                    }
                }),
            )
            .route(
                "/key",
                post(|| async { Json(json!({"api_key":"ready","is_subs_active":true})) }),
            );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let client = crate::infra::http::direct_client_builder().build().unwrap();
        let mut flow = DeviceFlow {
            code: Zeroizing::new("private-code".into()),
            expires_ms: 90000,
            next_poll_ms: 0,
            interval: 1,
            transient_delay: 0,
            pending_reason: "authorization_pending",
            completed: None,
        };
        for send in [true, false, true, false] {
            let now = flow.next_poll_ms - i64::from(!send);
            assert!(poll_at(
                &client,
                &mut flow,
                now,
                &format!("{origin}/token"),
                &format!("{origin}/key")
            )
            .await
            .unwrap()
            .is_none());
        }
        assert_eq!(flow.pending_reason, "rate_limited");
        let next = flow.next_poll_ms;
        assert!(next >= 13000);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let done = poll_at(
            &client,
            &mut flow,
            next,
            &format!("{origin}/token"),
            &format!("{origin}/key"),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(done.access_token.as_deref(), Some("ready"));
        task.abort();
    }
    #[test]
    fn muse_manual_reissue_failure_preserves_the_live_inference_key() {
        let mut accounts = crate::domain::accounts::store::AccountStore::default();
        let account = accounts.upsert(
            serde_json::from_value(
                json!({"id":"manual","providerType":"muse_oauth","accessToken":"valid",
            "raw":{"museDeviceAccessToken":"dca:fixture","museScopePrivateKey":"scope"}}),
            )
            .unwrap(),
        );
        let revoked = accounts
            .mark_native_refresh_failure_with_relogin_hint(
                &account.id,
                "device expired".into(),
                OAuthErrorKind::InvalidGrant,
                true,
            )
            .unwrap();
        assert!(crate::domain::muse::can_infer(&revoked));
        assert!(!can_mint(&revoked, 0));
        assert!(!revoked.needs_relogin);
    }

    #[tokio::test]
    async fn muse_key_denial_is_not_always_missing_subscription() {
        let app = Router::new().route(
            "/:code",
            post(
                |axum::extract::Path(code): axum::extract::Path<String>| async move {
                    (StatusCode::FORBIDDEN, Json(json!({"error":{"code":code}})))
                },
            ),
        );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let client = crate::infra::http::direct_client_builder().build().unwrap();
        for (code, kind) in [
            ("subscription_required", OAuthErrorKind::AccessDenied),
            ("access_denied", OAuthErrorKind::ProviderRejected),
        ] {
            let failure = mint_at(&client, &format!("{origin}/{code}"), "dca:fixture")
                .await
                .err()
                .unwrap();
            assert_eq!(failure.kind, kind);
            assert!(!failure.immediate_relogin);
        }
        server.abort();
    }

    #[tokio::test]
    async fn muse_denied_and_expired_device_grants_are_terminal() {
        let app = Router::new().route(
            "/:error",
            post(
                |axum::extract::Path(code): axum::extract::Path<String>| async move {
                    (StatusCode::BAD_REQUEST, Json(json!({"error":code})))
                },
            ),
        );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let client = crate::infra::http::direct_client_builder().build().unwrap();
        for (code, status) in [("access_denied", 403), ("expired_token", 401)] {
            let mut flow = DeviceFlow {
                code: Zeroizing::new("private-code".into()),
                expires_ms: 60000,
                next_poll_ms: 1,
                interval: 1,
                pending_reason: "authorization_pending",
                transient_delay: 0,
                completed: None,
            };
            let error = poll_at(
                &client,
                &mut flow,
                2000,
                &format!("{origin}/{code}"),
                &origin,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status_code, status);
            assert!(!error.retryable && flow.completed.is_none());
        }
        task.abort();
    }
}
