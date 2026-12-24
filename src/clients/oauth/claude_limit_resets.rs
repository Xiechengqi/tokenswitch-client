//! Native Claude limit reset queries and a single, non-retrying claim.
use crate::domain::accounts::{
    claude_limit_resets::{self as resets, Live, Status},
    store::Account,
};
use crate::domain::claude_cli::claude_cli_user_agent;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

pub(crate) struct Client {
    http: reqwest::Client,
    origin: String,
    timeout: Duration,
}
#[derive(Debug)]
pub(crate) struct Failure {
    pub reason: &'static str,
    retry_ms: i64,
}

impl Failure {
    fn new(reason: &'static str) -> Self {
        Self {
            reason,
            retry_ms: 60_000,
        }
    }
    pub fn stale(&self, old: Option<Status>, now: i64) -> Status {
        let mut s = old.unwrap_or_default();
        s.stale = true;
        s.retry_at_ms = Some(now.saturating_add(self.retry_ms));
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub outcome: String,
    pub cleared: Vec<String>,
    pub cooldown_until_ms: Option<i64>,
}
impl Receipt {
    pub fn unknown() -> Self {
        Self {
            outcome: "unknown".into(),
            cleared: vec![],
            cooldown_until_ms: None,
        }
    }
    fn parse(body: &Value) -> Option<Self> {
        if body.get("error").is_some()
            || matches!(
                body["reason"].as_str(),
                Some("reset_unconfirmed" | "stamp_indeterminate" | "claim_unconfirmed")
            )
        {
            return None;
        }
        let outcome = match body["result"].as_str()? {
            v @ ("reset" | "not_limited" | "already_used" | "ineligible" | "cooldown") => v,
            _ => return None,
        };
        let mut cleared = vec![];
        if let Some(list) = body.get("cleared") {
            for entry in list.as_array()? {
                let w = entry.as_str()?;
                if resets::known_window(w) && !cleared.iter().any(|v| v == w) {
                    cleared.push(w.to_owned());
                }
            }
        }
        if outcome != "reset" && !cleared.is_empty() {
            return None;
        }
        let cooldown_until_ms = match &body["cooldown_until"] {
            Value::Null => None,
            value => Some(
                chrono::DateTime::parse_from_rfc3339(value.as_str()?)
                    .ok()?
                    .timestamp_millis(),
            ),
        };
        Some(Self {
            outcome: outcome.into(),
            cleared,
            cooldown_until_ms,
        })
    }
}

impl Client {
    pub fn new(timeout: Duration) -> Result<Self, Failure> {
        let http = crate::infra::http::outbound_client_builder()
            .map_err(|_| Failure::new("transport"))?
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| Failure::new("transport"))?;
        Ok(Self {
            http,
            origin: "https://api.anthropic.com".into(),
            timeout,
        })
    }
    #[cfg(test)]
    pub fn with_origin(mut self, origin: &str) -> Self {
        assert!(origin.starts_with("http://127.0.0.1:"));
        self.origin = origin.into();
        self
    }
    async fn send(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<Value, Failure> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.origin))
            .bearer_auth(token)
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("x-app", "cli")
            .header("user-agent", claude_cli_user_agent())
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .timeout(self.timeout);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| Failure::new("transport"))?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(Failure::new("unauthorized"))
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let retry = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| {
                        s.parse::<i64>().ok().or_else(|| {
                            chrono::DateTime::parse_from_rfc2822(s)
                                .ok()
                                .map(|at| at.timestamp() - chrono::Utc::now().timestamp())
                        })
                    })
                    .unwrap_or(180)
                    .clamp(1, 86400);
                return Err(Failure {
                    reason: "rateLimited",
                    retry_ms: retry * 1000,
                });
            }
            _ => return Err(Failure::new("unavailable")),
        }
        let bytes = crate::infra::http::read_response_body_limited(&mut response, 1024 * 1024)
            .await
            .map_err(|_| Failure::new("invalid"))?;
        serde_json::from_slice(&bytes).map_err(|_| Failure::new("invalid"))
    }
    pub async fn query(&self, token: &str) -> Result<Live, Failure> {
        let body = self
            .send(
                Method::GET,
                "/api/oauth/usage?cedar_ember=1&skip_spend=1",
                token,
                None,
            )
            .await?;
        resets::parse(&body, crate::infra::time::now_ms() as i64)
            .ok_or_else(|| Failure::new("invalid"))
    }
    pub async fn profile(&self, token: &str) -> Result<(Uuid, Option<Uuid>), Failure> {
        let body = self
            .send(Method::GET, "/api/oauth/profile", token, None)
            .await?;
        let uuid = |v: &Value| {
            v.as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .filter(|id| !id.is_nil())
        };
        if body.get("error").is_some() {
            return Err(Failure::new("invalid"));
        }
        let org = uuid(&body["organization"]["uuid"]).ok_or_else(|| Failure::new("identity"))?;
        let principal = body
            .pointer("/account/uuid")
            .map(|v| uuid(v).ok_or_else(|| Failure::new("identity")))
            .transpose()?;
        Ok((org, principal))
    }
    pub async fn claim(&self, token: &str, org: Uuid, grant: &str, request: Uuid) -> Receipt {
        let body =
            json!({"program":"cedar_ember","grant_id":grant,"request_id":request.to_string()});
        match self
            .send(
                Method::POST,
                &format!("/api/organizations/{org}/reset_rate_limits"),
                token,
                Some(body),
            )
            .await
        {
            Ok(body) => Receipt::parse(&body).unwrap_or_else(Receipt::unknown),
            Err(e) if e.reason == "unauthorized" => Receipt {
                outcome: "unauthorized".into(),
                ..Receipt::unknown()
            },
            Err(_) => Receipt::unknown(),
        }
    }
}

pub(crate) async fn enrichment(
    account: &Account,
    token: &str,
    now: i64,
    timeout: Duration,
    force: bool,
) -> Option<Status> {
    if !resets::supported(account) {
        return None;
    }
    let prior = resets::cached(account);
    if prior
        .as_ref()
        .is_some_and(|s| (!force && s.fresh(now)) || s.retry_at_ms.is_some_and(|t| t > now))
    {
        return prior;
    }
    let result = async { Client::new(timeout)?.query(token).await }.await;
    Some(match result {
        Ok(mut live) => {
            live.status.hold_until_ms = prior.and_then(|s| s.hold_until_ms).filter(|at| *at > now);
            live.status
        }
        Err(e) => e.stale(prior, now),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipts_require_definitive_results_and_never_echo_identifiers() {
        for reason in [
            "stamp_indeterminate",
            "reset_unconfirmed",
            "claim_unconfirmed",
        ] {
            assert!(Receipt::parse(&json!({"result":"reset","reason":reason})).is_none());
        }
        for invalid in [
            json!({}),
            json!({"result":"unexpected"}),
            json!({"result":"cooldown","cleared":["seven_day"]}),
            json!({"result":"reset","cleared":123}),
            json!({"result":"reset","error":"private"}),
        ] {
            assert!(Receipt::parse(&invalid).is_none());
        }
        let parsed=Receipt::parse(&json!({"result":"reset","grant_id":"secret","cleared":["five_hour","five_hour","private"]})).unwrap();
        assert_eq!(parsed.cleared, ["five_hour"]);
        assert!(!json!(parsed).to_string().contains("secret"));
    }
    #[tokio::test]
    async fn retry_after_is_observed_and_redirects_never_receive_a_claim() {
        use axum::{
            routing::{get, post},
            Router,
        };
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(Duration::from_secs(3))
            .unwrap()
            .with_origin(&format!("http://{}", l.local_addr().unwrap()));
        let routes = Router::new()
            .route(
                "/api/oauth/usage",
                get(|| async { (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "90")]) }),
            )
            .route(
                "/api/organizations/{org}/reset_rate_limits",
                post(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [("location", "/redirected")],
                    )
                }),
            )
            .route(
                "/redirected",
                post(|| async { axum::Json(json!({"result":"reset"})) }),
            );
        let t = tokio::spawn(async move { axum::serve(l, routes).await.unwrap() });
        let error = client.query("fake").await.err().unwrap();
        assert_eq!(error.stale(None, 100).retry_at_ms, Some(90_100));
        let receipt = client
            .claim("fake", Uuid::new_v4(), "test", Uuid::new_v4())
            .await;
        assert_eq!(receipt, Receipt::unknown());
        t.abort();
    }
}
