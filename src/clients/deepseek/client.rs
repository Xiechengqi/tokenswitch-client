use super::pow::{solve_and_build_header, DeepSeekPowChallenge, PowCapacityError};
use futures_util::StreamExt;
use reqwest::{header::HeaderMap, Client, Response};
use serde_json::Value;
use std::time::Duration;
use thiserror::Error;

pub(crate) const COMPLETION_TARGET_PATH: &str = "/api/v0/chat/completion";
const DEEPSEEK_WEB_ORIGIN: &str = "https://chat.deepseek.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DELETE_SESSION_TIMEOUT: Duration = Duration::from_secs(10);
const COMPLETION_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CONTROL_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug, Error)]
pub enum DeepSeekClientError {
    #[error("DeepSeek {operation} rejected the Web credential (40003)")]
    CredentialInvalid { operation: &'static str },
    #[error("DeepSeek local proof-of-work capacity is exhausted")]
    PowCapacity,
    #[error("DeepSeek {operation} account is muted: {message}")]
    UserMuted {
        operation: &'static str,
        mute_until: Option<i64>,
        message: String,
    },
    #[error("DeepSeek {operation} hit {kind} challenge (HTTP {status_code})")]
    WafChallenge {
        operation: &'static str,
        kind: &'static str,
        status_code: u16,
    },
    #[error("DeepSeek {operation} network error: {message}")]
    Network {
        operation: &'static str,
        message: String,
    },
    #[error("DeepSeek {operation} returned HTTP {status_code}: {message}")]
    Upstream {
        operation: &'static str,
        status_code: u16,
        message: String,
    },
    #[error("DeepSeek {operation} protocol error: {message}")]
    Protocol {
        operation: &'static str,
        message: String,
    },
}

impl DeepSeekClientError {
    pub fn status_code(&self) -> Option<u16> {
        match self {
            Self::Upstream { status_code, .. } | Self::WafChallenge { status_code, .. } => {
                Some(*status_code)
            }
            Self::UserMuted { .. } => Some(429),
            Self::CredentialInvalid { .. }
            | Self::PowCapacity
            | Self::Network { .. }
            | Self::Protocol { .. } => None,
        }
    }

    pub fn is_authentication_failure(&self) -> bool {
        matches!(
            self,
            Self::CredentialInvalid { .. }
                | Self::Upstream {
                    status_code: 401,
                    ..
                }
        )
    }

    pub fn operation(&self) -> &'static str {
        match self {
            Self::PowCapacity => "create_pow",
            Self::CredentialInvalid { operation } => operation,
            Self::UserMuted { operation, .. }
            | Self::WafChallenge { operation, .. }
            | Self::Network { operation, .. }
            | Self::Upstream { operation, .. }
            | Self::Protocol { operation, .. } => operation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekCompletionRequest<'a> {
    pub session_id: &'a str,
    pub parent_message_id: Option<i64>,
    pub model: &'a str,
    pub prompt: &'a str,
    pub ref_file_ids: &'a [String],
    pub stream: bool,
    pub thinking_enabled: bool,
    pub search_enabled: bool,
}

#[derive(Clone)]
pub struct DeepSeekWebClient {
    #[cfg(test)]
    session_profile: u8,
    http: Client,
    api_base: String,
}

impl DeepSeekWebClient {
    pub fn new() -> Self {
        let http = crate::infra::http::direct_client_builder()
            .build()
            .unwrap_or_else(|_| {
                crate::infra::http::direct_client().expect("default direct HTTP client must build")
            });
        Self::with_http_client_and_api_base(http, DEEPSEEK_WEB_ORIGIN)
    }

    pub fn with_http_client(http: Client) -> Self {
        Self::with_http_client_and_api_base(http, DEEPSEEK_WEB_ORIGIN)
    }

    #[cfg(test)]
    pub fn with_api_base(api_base: impl Into<String>) -> Self {
        let http = crate::infra::http::direct_client_builder()
            .build()
            .unwrap_or_else(|_| {
                crate::infra::http::direct_client().expect("default direct HTTP client must build")
            });
        Self::with_http_client_and_api_base(http, api_base)
    }

    pub(crate) fn with_http_client_and_api_base(http: Client, api_base: impl Into<String>) -> Self {
        let requested = api_base.into().trim_end_matches('/').to_string();
        #[cfg(test)]
        let api_base = requested;
        #[cfg(not(test))]
        let api_base = {
            let _ = requested;
            DEEPSEEK_WEB_ORIGIN.to_string()
        };
        Self {
            http,
            api_base,
            #[cfg(test)]
            session_profile: b'A',
        }
    }

    fn session_headers(&self) -> HeaderMap {
        #[cfg(test)]
        if self.session_profile != b'A' {
            let mut headers = deepseek_base_headers();
            for (key, value) in [
                ("user-agent", "Mozilla/5.0"),
                ("origin", DEEPSEEK_WEB_ORIGIN),
                ("referer", "https://chat.deepseek.com/"),
                ("x-client-platform", "web"),
                ("x-client-version", "2.3.0"),
                ("x-client-timezone-offset", "28800"),
                ("x-client-bundle-id", "com.deepseek.chat"),
            ] {
                headers.insert(key, reqwest::header::HeaderValue::from_static(value));
            }
            return headers;
        }
        deepseek_base_headers()
    }

    pub(crate) fn http_client(&self) -> &Client {
        &self.http
    }

    pub(crate) fn api_base(&self) -> &str {
        &self.api_base
    }

    pub async fn start_completion(
        &self,
        token: &str,
        model: &str,
        prompt: &str,
    ) -> Result<Response, DeepSeekClientError> {
        let session_id = self.create_session(token).await?;
        let pow = self.create_pow_header(token).await?;
        self.completion(
            token,
            &pow,
            DeepSeekCompletionRequest {
                session_id: &session_id,
                parent_message_id: None,
                model,
                prompt,
                ref_file_ids: &[],
                stream: true,
                thinking_enabled: false,
                search_enabled: false,
            },
        )
        .await
    }

    /// A temporary session validates authentication without sending a prompt.
    pub(crate) async fn verify_token(&self, token: &str) -> Result<(), DeepSeekClientError> {
        let id = self.create_session(token).await?;
        self.delete_sessions(token, &[id]).await;
        Ok(())
    }

    pub(crate) async fn delete_sessions(&self, token: &str, session_ids: &[String]) {
        if session_ids.is_empty() {
            return;
        }
        let _ = self
            .http
            .post(format!("{}/api/v0/chat_session/delete", self.api_base))
            .headers(self.session_headers())
            .bearer_auth(token)
            .json(&serde_json::json!({"chat_session_ids": session_ids}))
            .timeout(DELETE_SESSION_TIMEOUT)
            .send()
            .await;
    }

    pub(crate) async fn create_session(&self, token: &str) -> Result<String, DeepSeekClientError> {
        let payload = serde_json::json!({"agent":"chat"});
        let headers = self.session_headers();
        #[cfg(test)]
        let (payload, headers) = {
            let mut headers = headers;
            if self.session_profile == b'D' {
                let pow = self.create_pow_header(token).await?;
                headers.insert("x-ds-pow-response", pow.parse().expect("valid PoW header"));
            }
            let payload = if matches!(self.session_profile, b'C' | b'D') {
                serde_json::json!({"target_path":COMPLETION_TARGET_PATH})
            } else {
                payload
            };
            (payload, headers)
        };
        let value = self
            .post_json(
                &format!("{}/api/v0/chat_session/create", self.api_base),
                token,
                &payload,
                headers,
            )
            .await?;
        ensure_ok(&value, "create_session")?;
        extract_session_id(&value).ok_or_else(|| DeepSeekClientError::Protocol {
            operation: "create_session",
            message: "response is missing a session id".to_string(),
        })
    }

    pub(crate) async fn create_pow_header(
        &self,
        token: &str,
    ) -> Result<String, DeepSeekClientError> {
        self.create_pow_header_for_path(token, COMPLETION_TARGET_PATH)
            .await
    }

    pub(crate) async fn create_pow_header_for_path(
        &self,
        token: &str,
        target_path: &str,
    ) -> Result<String, DeepSeekClientError> {
        let value = self
            .post_json(
                &format!("{}/api/v0/chat/create_pow_challenge", self.api_base),
                token,
                &serde_json::json!({"target_path": target_path}),
                self.session_headers(),
            )
            .await?;
        ensure_ok(&value, "create_pow")?;
        let challenge_value = value
            .pointer("/data/biz_data/challenge")
            .ok_or_else(|| DeepSeekClientError::Protocol {
                operation: "create_pow",
                message: "response is missing a challenge".to_string(),
            })?
            .clone();
        let challenge: DeepSeekPowChallenge =
            serde_json::from_value(challenge_value).map_err(|error| {
                DeepSeekClientError::Protocol {
                    operation: "create_pow",
                    message: error.to_string(),
                }
            })?;
        solve_and_build_header(&challenge).await.map_err(|error| {
            if error.is::<PowCapacityError>() {
                DeepSeekClientError::PowCapacity
            } else {
                DeepSeekClientError::Protocol {
                    operation: "create_pow",
                    message: error.to_string(),
                }
            }
        })
    }

    pub(crate) async fn completion(
        &self,
        token: &str,
        pow_header: &str,
        request: DeepSeekCompletionRequest<'_>,
    ) -> Result<Response, DeepSeekClientError> {
        self.completion_observed(token, pow_header, request, |body| body, || {})
            .await
    }

    pub(crate) async fn completion_observed(
        &self,
        token: &str,
        pow_header: &str,
        request: DeepSeekCompletionRequest<'_>,
        observe_body: impl FnOnce(bytes::Bytes) -> bytes::Bytes,
        observe_headers: impl FnOnce(),
    ) -> Result<Response, DeepSeekClientError> {
        let payload = completion_payload(&request);
        let encoded =
            serde_json::to_vec(&payload).map_err(|error| DeepSeekClientError::Protocol {
                operation: "completion",
                message: error.to_string(),
            })?;
        let response = self
            .http
            .post(format!("{}/api/v0/chat/completion", self.api_base))
            .headers(deepseek_base_headers())
            .bearer_auth(token)
            .header("x-ds-pow-response", pow_header)
            .body(observe_body(bytes::Bytes::from(encoded)))
            .timeout(COMPLETION_HEADER_TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .map_err(|error| DeepSeekClientError::Network {
                operation: "completion",
                message: error.to_string(),
            })?;
        observe_headers();
        if let Some(kind) = detect_waf_challenge(response.status(), response.headers()) {
            return Err(DeepSeekClientError::WafChallenge {
                operation: "completion",
                kind,
                status_code: response.status().as_u16(),
            });
        }
        if response
            .content_length()
            .is_some_and(|length| length > 64 * 1024 * 1024)
        {
            return Err(DeepSeekClientError::Protocol {
                operation: "completion",
                message: "declared response body exceeds 64 MiB".to_string(),
            });
        }
        Ok(response)
    }

    async fn post_json(
        &self,
        url: &str,
        token: &str,
        payload: &Value,
        headers: HeaderMap,
    ) -> Result<Value, DeepSeekClientError> {
        let resp = self
            .http
            .post(url)
            .headers(headers)
            .bearer_auth(token)
            .json(payload)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .map_err(|error| DeepSeekClientError::Network {
                operation: control_operation(url),
                message: error.to_string(),
            })?;
        let status = resp.status();
        let operation = control_operation(url);
        if let Some(kind) = detect_waf_challenge(status, resp.headers()) {
            return Err(DeepSeekClientError::WafChallenge {
                operation,
                kind,
                status_code: status.as_u16(),
            });
        }
        let body = read_bounded_body(resp, operation).await?;
        if !status.is_success() {
            return Err(DeepSeekClientError::Upstream {
                operation,
                status_code: status.as_u16(),
                message: sanitized_upstream_message(&body),
            });
        }
        serde_json::from_slice(&body).map_err(|error| DeepSeekClientError::Protocol {
            operation,
            message: format!("response is not valid JSON: {error}"),
        })
    }
}

impl Default for DeepSeekWebClient {
    fn default() -> Self {
        Self::new()
    }
}

pub fn deepseek_base_headers() -> HeaderMap {
    let mut headers = deepseek_multipart_base_headers();
    headers.insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    headers
}

pub(crate) fn deepseek_multipart_base_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        reqwest::header::HeaderValue::from_static("DeepSeek/2.0.4 Android/35"),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        "accept-charset",
        reqwest::header::HeaderValue::from_static("UTF-8"),
    );
    headers.insert(
        "x-client-platform",
        reqwest::header::HeaderValue::from_static("android"),
    );
    headers.insert(
        "x-client-version",
        reqwest::header::HeaderValue::from_static("2.0.4"),
    );
    headers.insert(
        "x-client-locale",
        reqwest::header::HeaderValue::from_static("zh_CN"),
    );
    headers
}

pub(crate) fn detect_waf_challenge(
    status: reqwest::StatusCode,
    headers: &HeaderMap,
) -> Option<&'static str> {
    let aws_action = headers
        .get("x-amzn-waf-action")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if status.as_u16() == 405 && aws_action.eq_ignore_ascii_case("captcha") {
        return Some("aws_waf_captcha");
    }
    if status.as_u16() == 202 && aws_action.eq_ignore_ascii_case("challenge") {
        return Some("aws_waf_challenge");
    }
    let cf_mitigated = headers
        .get("cf-mitigated")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if matches!(status.as_u16(), 403 | 429) && cf_mitigated.eq_ignore_ascii_case("challenge") {
        return Some("cloudflare_challenge");
    }
    None
}

pub(crate) fn ensure_ok(value: &Value, op: &str) -> Result<(), DeepSeekClientError> {
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
    let biz_code = value
        .pointer("/data/biz_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if code == 0 && biz_code == 0 {
        return Ok(());
    }
    let msg = value
        .pointer("/data/biz_msg")
        .or_else(|| value.get("msg"))
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    let operation = match op {
        "create_session" => "create_session",
        "create_pow" => "create_pow",
        "upload_file" => "upload_file",
        "fetch_files" => "fetch_files",
        _ => "control",
    };
    if code == 40003 || biz_code == 40003 {
        return Err(DeepSeekClientError::CredentialInvalid { operation });
    }
    if biz_code == 5 || msg.to_ascii_lowercase().contains("mute") {
        let mute_until = value
            .pointer("/data/biz_data/mute_until")
            .or_else(|| value.pointer("/data/mute_until"))
            .and_then(Value::as_i64);
        return Err(DeepSeekClientError::UserMuted {
            operation,
            mute_until,
            message: "user is muted".into(),
        });
    }
    Err(DeepSeekClientError::Protocol {
        operation,
        message: format!("code={code} biz_code={biz_code}"),
    })
}

fn extract_session_id(value: &Value) -> Option<String> {
    value
        .pointer("/data/biz_data/id")
        .or_else(|| value.pointer("/data/biz_data/chat_session/id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

fn completion_payload(request: &DeepSeekCompletionRequest<'_>) -> Value {
    serde_json::json!({
        "chat_session_id": request.session_id,
        "parent_message_id": request.parent_message_id,
        "model_type": model_type(request.model),
        "prompt": request.prompt,
        "ref_file_ids": request.ref_file_ids,
        "stream": request.stream,
        "thinking_enabled": request.thinking_enabled,
        "search_enabled": request.search_enabled,
        "preempt": false,
    })
}

fn control_operation(url: &str) -> &'static str {
    if url.ends_with("/chat_session/create") {
        "create_session"
    } else if url.ends_with("/chat/create_pow_challenge") {
        "create_pow"
    } else if url.ends_with("/file/upload_file") {
        "upload_file"
    } else if url.ends_with("/file/fetch_files") {
        "fetch_files"
    } else {
        "control"
    }
}

pub(crate) async fn read_bounded_body(
    response: Response,
    operation: &'static str,
) -> Result<Vec<u8>, DeepSeekClientError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_CONTROL_BODY_BYTES as u64)
    {
        return Err(DeepSeekClientError::Protocol {
            operation,
            message: "declared response body exceeds 1 MiB".to_string(),
        });
    }
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| DeepSeekClientError::Network {
            operation,
            message: error.without_url().to_string(),
        })?;
        if body.len().saturating_add(chunk.len()) > MAX_CONTROL_BODY_BYTES {
            return Err(DeepSeekClientError::Protocol {
                operation,
                message: "response body exceeds 1 MiB".to_string(),
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub(crate) fn sanitized_upstream_message(body: &[u8]) -> String {
    // Upstream bodies can echo authorization headers or the prompt.
    format!("upstream rejected request ({} bytes)", body.len())
}

/// The Web upstream exposes one switchable mode and rewrites every other
/// `model_type` to `default` (2026-10 evidence). Reviewed catalog ids only
/// select thinking/search; they never select a different upstream model.
pub(crate) fn model_type(_model: &str) -> &'static str {
    "default"
}

#[cfg(test)]
mod tests {

    #[test]
    fn deepseek_business_auth_error_never_echoes_the_body() {
        for value in [
            serde_json::json!({"code":40003,"msg":"secret"}),
            serde_json::json!({"code":0,"data":{"biz_code":40003,"biz_msg":"secret"}}),
        ] {
            let error = super::ensure_ok(&value, "create_session").unwrap_err();
            assert!(error.is_authentication_failure());
            assert_eq!(error.operation(), "create_session");
            assert!(!error.to_string().contains("secret"));
        }
    }

    #[test]
    fn pow_capacity_error_is_local_and_never_authentication_or_upstream_status() {
        let error = super::DeepSeekClientError::PowCapacity;
        assert_eq!(error.status_code(), None);
        assert!(!error.is_authentication_failure());
        assert_eq!(error.operation(), "create_pow");
    }
    use super::*;
    use crate::clients::deepseek::pow::{deepseek_hash_v1, DeepSeekPowChallenge};
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn solvable_pow_challenge() -> DeepSeekPowChallenge {
        let salt = "tokenswitch_test";
        let expire_at = chrono::Utc::now().timestamp() + 60;
        let answer = 42_i64;
        let digest = deepseek_hash_v1(format!("{salt}_{expire_at}_{answer}").as_bytes());
        DeepSeekPowChallenge {
            algorithm: "DeepSeekHashV1".to_string(),
            challenge: hex::encode(digest),
            salt: salt.to_string(),
            expire_at,
            difficulty: answer + 1,
            expire_after: Some(60),
            signature: "test-signature".to_string(),
            target_path: COMPLETION_TARGET_PATH.to_string(),
        }
    }

    #[tokio::test]
    async fn deepseek_verify_only_creates_and_retires_a_temporary_session() {
        let deleted = Arc::new(AtomicUsize::new(0));
        let seen = deleted.clone();
        let router=Router::new().route("/api/v0/chat_session/create",post(|headers: HeaderMap|async move {
            if headers["authorization"]=="Bearer test-valid"{
                Json(json!({"code":0,"data":{"biz_data":{"chat_session":{"id":"temporary"}}}}))
            }else{Json(json!({"code":40003,"msg":"echo"}))}
        })).route("/api/v0/chat_session/delete",post(move |Json(value):Json<Value>|async move{
            assert_eq!(value["chat_session_ids"],json!(["temporary"]));
            seen.fetch_add(1,Ordering::SeqCst);
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client =
            DeepSeekWebClient::with_api_base(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        assert!(client
            .verify_token("invalid")
            .await
            .unwrap_err()
            .is_authentication_failure());
        client.verify_token("test-valid").await.unwrap();
        assert_eq!(deleted.load(Ordering::SeqCst), 1);
        server.abort();
    }

    // One explicit profile per invocation. This experiment never runs on user traffic.
    #[tokio::test]
    #[ignore = "requires an authorized Web token and an explicit session profile"]
    async fn deepseek_live_session_profile() {
        let profile = std::env::var("DEEPSEEK_SESSION_PROFILE").expect("choose A, B, C or D");
        assert!(matches!(profile.as_str(), "A" | "B" | "C" | "D"));
        let raw = std::env::var("DEEPSEEK_WEB_TOKEN").expect("missing Web token");
        let token = crate::domain::accounts::managers::normalize_deepseek_token(&raw).unwrap();
        let mut client = DeepSeekWebClient::new();
        client.session_profile = profile.as_bytes()[0];
        client
            .verify_token(&token)
            .await
            .expect("session verification failed");
    }

    #[tokio::test]
    async fn start_completion_hits_mocked_deepseek_endpoints() {
        let challenge = solvable_pow_challenge();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let completion_hits = Arc::new(AtomicUsize::new(0));
        let completion_hits_for_route = completion_hits.clone();
        let app = Router::new()
            .route(
                "/api/v0/chat_session/create",
                post(|| async {
                    Json(json!({
                        "code": 0,
                        "data": {"biz_code": 0, "biz_data": {"id": "session-test"}}
                    }))
                }),
            )
            .route(
                "/api/v0/chat/create_pow_challenge",
                post({
                    let challenge = challenge.clone();
                    move || {
                        let challenge = challenge.clone();
                        async move {
                            Json(json!({
                                "code": 0,
                                "data": {
                                    "biz_code": 0,
                                    "biz_data": {"challenge": challenge}
                                }
                            }))
                        }
                    }
                }),
            )
            .route(
                "/api/v0/chat/completion",
                post({
                    let completion_hits_for_route = completion_hits_for_route.clone();
                    move |headers: axum::http::HeaderMap| {
                        let completion_hits_for_route = completion_hits_for_route.clone();
                        async move {
                            assert_eq!(
                                headers
                                    .get("authorization")
                                    .and_then(|value| value.to_str().ok()),
                                Some("Bearer imported-token")
                            );
                            assert!(headers.contains_key("x-ds-pow-response"));
                            completion_hits_for_route.fetch_add(1, Ordering::SeqCst);
                            (
                                axum::http::StatusCode::OK,
                                "data: {\"p\":\"response/content\",\"v\":\"hello\"}\ndata: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n",
                            )
                        }
                    }
                }),
            );
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = DeepSeekWebClient::with_api_base(&base);
        let response = client
            .start_completion("imported-token", "deepseek-v4-flash", "User: ping")
            .await
            .unwrap();
        let body = response.text().await.unwrap_or_default();
        assert!(body.contains("hello"));
        assert_eq!(completion_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn completion_payload_includes_parent_message_id_refs_stream_and_default_model_type() {
        let refs = vec!["file-1".to_string()];
        let payload = completion_payload(&DeepSeekCompletionRequest {
            session_id: "sess-1",
            parent_message_id: Some(42),
            model: "deepseek-v4-pro",
            prompt: "hello",
            ref_file_ids: &refs,
            stream: true,
            thinking_enabled: true,
            search_enabled: false,
        });
        assert_eq!(payload["chat_session_id"], "sess-1");
        assert_eq!(payload["parent_message_id"], 42);
        assert_eq!(payload["model_type"], "default");
        assert_eq!(payload["ref_file_ids"], json!(["file-1"]));
        assert_eq!(payload["stream"], true);
        assert_eq!(payload["thinking_enabled"], true);
        assert_eq!(payload["search_enabled"], false);
    }

    #[test]
    fn detect_waf_challenge_identifies_aws_and_cloudflare_markers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-amzn-waf-action",
            reqwest::header::HeaderValue::from_static("captcha"),
        );
        assert_eq!(
            detect_waf_challenge(reqwest::StatusCode::METHOD_NOT_ALLOWED, &headers),
            Some("aws_waf_captcha")
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            "x-amzn-waf-action",
            reqwest::header::HeaderValue::from_static("challenge"),
        );
        assert_eq!(
            detect_waf_challenge(reqwest::StatusCode::ACCEPTED, &headers),
            Some("aws_waf_challenge")
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            "cf-mitigated",
            reqwest::header::HeaderValue::from_static("challenge"),
        );
        assert_eq!(
            detect_waf_challenge(reqwest::StatusCode::FORBIDDEN, &headers),
            Some("cloudflare_challenge")
        );
        assert_eq!(
            detect_waf_challenge(reqwest::StatusCode::TOO_MANY_REQUESTS, &headers),
            Some("cloudflare_challenge")
        );
        assert_eq!(
            detect_waf_challenge(reqwest::StatusCode::OK, &headers),
            None
        );
    }

    #[test]
    fn ensure_ok_maps_biz_code_5_and_mute_msg_to_user_muted() {
        let value = json!({
            "code": 0,
            "data": {
                "biz_code": 5,
                "biz_msg": "user is muted",
                "biz_data": {"mute_until": 1_800_000_000}
            }
        });
        let error = ensure_ok(&value, "create_session").unwrap_err();
        match error {
            DeepSeekClientError::UserMuted {
                operation,
                mute_until,
                message,
            } => {
                assert_eq!(operation, "create_session");
                assert_eq!(mute_until, Some(1_800_000_000));
                assert!(message.contains("muted"));
            }
            other => panic!("expected UserMuted, got {other:?}"),
        }
    }
}
