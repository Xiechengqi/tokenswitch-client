mod limits;
use limits::Resource;
use std::fmt;
use std::time::{Duration, SystemTime};

use chrono::DateTime;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, RETRY_AFTER,
};
use reqwest::{Client, Method, StatusCode, Url};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::domain::providers::ollama_cloud::{
    OllamaBalanceWindow, OllamaCloudAccountView, OllamaCloudActivityPeriod,
    OllamaCloudActivityView, OllamaCloudBalance, OllamaCloudErrorKind, OllamaCloudModelUsage,
    OllamaCloudUsageView, OllamaCloudUsageWindow, OllamaCloudUsageWindowKind,
    OllamaIncludedBalance, OllamaRetryAfter, OllamaUsageHistory, OLLAMA_CLOUD_MAX_MODELS,
};
use crate::domain::providers::ollama_device::DeviceKey;

const OLLAMA_CLOUD_ORIGIN: &str = "https://ollama.com";
const OLLAMA_ME_PATH: &str = "/api/me";
const OLLAMA_USAGE_PATH: &str = "/api/usage";
const OLLAMA_BALANCE_PATH: &str = "/api/balance";
const OLLAMA_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OLLAMA_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone)]
pub struct OllamaCloudClient {
    http: Client,
    limits: std::sync::Arc<limits::Limits>,
    me_endpoint: Url,
    usage_endpoint: Url,
    balance_endpoint: Url,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OllamaCloudFetchError {
    pub kind: OllamaCloudErrorKind,
    message: String,
    pub retry_after_ms: Option<u64>,
    pub(crate) device_signin_required: bool,
}

impl OllamaCloudFetchError {
    pub fn public_message(&self) -> &str {
        &self.message
    }

    #[cfg(test)]
    pub fn permits_stale(&self) -> bool {
        matches!(
            self.kind,
            OllamaCloudErrorKind::RateLimited | OllamaCloudErrorKind::Transient
        )
    }

    pub(crate) fn authentication() -> Self {
        Self::new(
            OllamaCloudErrorKind::Authentication,
            "Ollama Cloud rejected the credential",
            None,
        )
    }

    fn rate_limited(retry_after_ms: Option<u64>) -> Self {
        Self::new(
            OllamaCloudErrorKind::RateLimited,
            "Ollama Cloud account information is rate limited",
            retry_after_ms,
        )
    }

    fn transient() -> Self {
        Self::new(
            OllamaCloudErrorKind::Transient,
            "Ollama Cloud account information is temporarily unavailable",
            None,
        )
    }

    fn invalid_response() -> Self {
        Self::new(
            OllamaCloudErrorKind::InvalidResponse,
            "Ollama Cloud returned an invalid account response",
            None,
        )
    }

    fn new(
        kind: OllamaCloudErrorKind,
        message: impl Into<String>,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            retry_after_ms,
            device_signin_required: false,
        }
    }
}

impl fmt::Display for OllamaCloudFetchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OllamaCloudFetchError {}

#[derive(Debug)]
pub struct OllamaCloudFetchResult {
    pub account: Result<OllamaCloudAccountView, OllamaCloudFetchError>,
    pub usage: Result<OllamaCloudUsageView, OllamaCloudFetchError>,
    pub balance: Result<OllamaCloudBalance, OllamaCloudFetchError>,
}

pub enum OllamaAuth<'a> {
    ApiKey(&'a str),
    Device(&'a DeviceKey),
}

impl OllamaCloudClient {
    pub(crate) fn transport(&self) -> Client {
        self.http.clone()
    }

    pub fn official() -> anyhow::Result<Self> {
        Self::for_origin(OLLAMA_CLOUD_ORIGIN)
    }

    fn for_origin(origin: &str) -> anyhow::Result<Self> {
        let origin = Url::parse(origin)?;
        if origin.cannot_be_a_base()
            || origin.username() != ""
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
        {
            anyhow::bail!("Ollama Cloud origin must be an origin URL");
        }
        let http = crate::infra::http::outbound_client_builder()?
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(OLLAMA_REQUEST_TIMEOUT)
            .pool_max_idle_per_host(2)
            .tcp_keepalive(Duration::from_secs(60))
            .no_gzip()
            .build()?;
        let mut usage_endpoint = exact_endpoint(&origin, OLLAMA_USAGE_PATH)?;
        usage_endpoint
            .query_pairs_mut()
            .append_pair("range", "7d")
            .append_pair("group_by", "model");
        Ok(Self {
            http,
            limits: Default::default(),
            me_endpoint: exact_endpoint(&origin, OLLAMA_ME_PATH)?,
            usage_endpoint,
            balance_endpoint: exact_endpoint(&origin, OLLAMA_BALANCE_PATH)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test_origin(origin: &str) -> anyhow::Result<Self> {
        Self::for_origin(origin)
    }

    #[cfg(test)]
    pub async fn fetch(&self, api_key: &str) -> OllamaCloudFetchResult {
        let auth = OllamaAuth::ApiKey(api_key);
        let account = self.fetch_account(&auth, None).await;
        self.fetch_sections(auth, OllamaRetryAfter::default(), None, account)
            .await
    }

    pub(crate) async fn fetch_account(
        &self,
        auth: &OllamaAuth<'_>,
        retry: Option<u64>,
    ) -> Result<OllamaCloudAccountView, OllamaCloudFetchError> {
        self.read_section(Method::POST, &self.me_endpoint, auth, retry, parse_account)
            .await
    }

    pub(crate) async fn fetch_sections(
        &self,
        auth: OllamaAuth<'_>,
        retry: OllamaRetryAfter,
        previous_id: Option<&str>,
        account: Result<OllamaCloudAccountView, OllamaCloudFetchError>,
    ) -> OllamaCloudFetchResult {
        let denied = account
            .as_ref()
            .is_err_and(|e| e.kind == OllamaCloudErrorKind::Authentication);
        let wrong_device = matches!(&auth, OllamaAuth::Device(key) if account.as_ref().is_ok_and(|view| {
            let id=view.id.as_deref().and_then(|id|uuid::Uuid::parse_str(id).ok()).filter(|id| !id.is_nil());
            id.is_none() || id!=key.account()
        }));
        if denied || wrong_device {
            return OllamaCloudFetchResult {
                account,
                usage: Err(OllamaCloudFetchError::authentication()),
                balance: Err(OllamaCloudFetchError::authentication()),
            };
        }
        let current = account.as_ref().ok().and_then(|v| v.id.as_deref());
        let device = match &auth {
            OllamaAuth::Device(key) => key.account().map(|id| id.to_string()),
            _ => None,
        };
        let subject = current
            .or_else(|| {
                if account.as_ref().is_err_and(|e| {
                    matches!(
                        e.kind,
                        OllamaCloudErrorKind::RateLimited | OllamaCloudErrorKind::Transient
                    )
                }) {
                    previous_id.or(device.as_deref())
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty())
            .map(|s| {
                uuid::Uuid::parse_str(s)
                    .map(|v| v.to_string())
                    .unwrap_or_else(|_| s.to_owned())
            });
        let (usage, balance) = tokio::join!(
            self.quota_section(
                Resource::Usage,
                subject.as_deref(),
                &auth,
                retry.usage,
                parse_usage
            ),
            self.quota_section(
                Resource::Balance,
                subject.as_deref(),
                &auth,
                retry.balance,
                parse_balance
            ),
        );
        OllamaCloudFetchResult {
            account,
            usage,
            balance,
        }
    }

    async fn quota_section<T>(
        &self,
        resource: Resource,
        subject: Option<&str>,
        auth: &OllamaAuth<'_>,
        retry: Option<u64>,
        parse: fn(&serde_json::Value) -> Result<T, OllamaCloudFetchError>,
    ) -> Result<T, OllamaCloudFetchError> {
        if retry.is_some() {
            return Err(OllamaCloudFetchError::rate_limited(retry));
        }
        if let Some(id) = subject {
            self.limits
                .reserve(id, resource, std::time::Instant::now())
                .map_err(|wait| OllamaCloudFetchError::rate_limited(Some(wait)))?;
        }
        let endpoint = match resource {
            Resource::Usage => &self.usage_endpoint,
            Resource::Balance => &self.balance_endpoint,
        };
        let result = self
            .read_section(Method::GET, endpoint, auth, None, parse)
            .await;
        if let (Some(id), Err(error)) = (subject, &result) {
            if error.kind == OllamaCloudErrorKind::RateLimited {
                self.limits.throttle(
                    id,
                    resource,
                    std::time::Instant::now(),
                    error.retry_after_ms,
                );
            }
        }
        result
    }

    async fn read_section<T>(
        &self,
        method: Method,
        endpoint: &Url,
        auth: &OllamaAuth<'_>,
        retry: Option<u64>,
        parse: fn(&serde_json::Value) -> Result<T, OllamaCloudFetchError>,
    ) -> Result<T, OllamaCloudFetchError> {
        if retry.is_some() {
            return Err(OllamaCloudFetchError::rate_limited(retry));
        }
        let body = self.execute_json(method, endpoint, auth).await?;
        parse(&body)
    }

    pub async fn device_account(
        &self,
        key: &DeviceKey,
    ) -> Result<OllamaCloudAccountView, OllamaCloudFetchError> {
        self.read_section(
            Method::POST,
            &self.me_endpoint,
            &OllamaAuth::Device(key),
            None,
            parse_account,
        )
        .await
    }

    pub async fn disconnect(&self, key: &DeviceKey) -> Result<(), OllamaCloudFetchError> {
        let endpoint = self
            .me_endpoint
            .join(&format!("/api/user/keys/{}", key.encoded_public_key()))
            .map_err(|_| OllamaCloudFetchError::invalid_response())?;
        self.execute_json(Method::DELETE, &endpoint, &OllamaAuth::Device(key))
            .await
            .map(|_| ())
    }

    async fn execute_json(
        &self,
        method: Method,
        endpoint: &Url,
        auth: &OllamaAuth<'_>,
    ) -> Result<serde_json::Value, OllamaCloudFetchError> {
        let mut url = endpoint.clone();
        let authorization = match auth {
            OllamaAuth::ApiKey(key) => authorization_value(key)?,
            OllamaAuth::Device(key) => {
                let signature = key
                    .authorize(method.as_str(), &mut url, chrono::Utc::now().timestamp())
                    .map_err(|_| OllamaCloudFetchError::authentication())?;
                let mut header = HeaderValue::from_str(&signature)
                    .map_err(|_| OllamaCloudFetchError::authentication())?;
                header.set_sensitive(true);
                header
            }
        };
        let content_type_json = method == Method::POST;
        let disconnect = method == Method::DELETE;
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(AUTHORIZATION, authorization);
        if content_type_json {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            headers.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
        }
        let mut response = self
            .http
            .request(method, url.clone())
            .headers(headers)
            .timeout(OLLAMA_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|_| OllamaCloudFetchError::transient())?;
        if response.url() != &url {
            return Err(OllamaCloudFetchError::invalid_response());
        }
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND if disconnect => {
                return Ok(serde_json::Value::Null)
            }
            status if status.is_success() => {}
            status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
                return Err(OllamaCloudFetchError {
                    device_signin_required: status == StatusCode::UNAUTHORIZED
                        && matches!(auth, OllamaAuth::Device(_))
                        && endpoint == &self.me_endpoint,
                    ..OllamaCloudFetchError::authentication()
                });
            }
            StatusCode::TOO_MANY_REQUESTS => {
                return Err(OllamaCloudFetchError::rate_limited(retry_after_ms(
                    response.headers(),
                )))
            }
            status if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT => {
                return Err(OllamaCloudFetchError::transient())
            }
            _ => return Err(OllamaCloudFetchError::invalid_response()),
        }
        if disconnect {
            return Ok(serde_json::Value::Null);
        }
        let bytes = crate::infra::http::read_response_body_limited(
            &mut response,
            MAX_OLLAMA_RESPONSE_BYTES,
        )
        .await
        .map_err(|error| {
            if error.is_connect()
                || matches!(
                    &error,
                    crate::infra::http::BoundedResponseBodyError::Request(inner)
                        if inner.is_timeout()
                )
            {
                OllamaCloudFetchError::transient()
            } else {
                OllamaCloudFetchError::invalid_response()
            }
        })?;
        serde_json::from_slice(&bytes).map_err(|_| OllamaCloudFetchError::invalid_response())
    }
}

fn exact_endpoint(origin: &Url, path: &str) -> anyhow::Result<Url> {
    let mut endpoint = origin.clone();
    endpoint.set_path(path);
    endpoint.set_query(None);
    endpoint.set_fragment(None);
    Ok(endpoint)
}

fn authorization_value(api_key: &str) -> Result<HeaderValue, OllamaCloudFetchError> {
    let api_key = api_key.trim();
    if api_key.is_empty() || api_key.len() > 4_096 {
        return Err(OllamaCloudFetchError::authentication());
    }
    let bearer = Zeroizing::new(format!("Bearer {api_key}"));
    let mut value =
        HeaderValue::from_str(&bearer).map_err(|_| OllamaCloudFetchError::authentication())?;
    value.set_sensitive(true);
    Ok(value)
}

fn retry_after_ms(headers: &HeaderMap) -> Option<u64> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.saturating_mul(1_000).min(MAX_SAFE_INTEGER));
    }
    let target = httpdate::parse_http_date(value).ok()?;
    Some(
        target
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .as_millis()
            .min(MAX_SAFE_INTEGER as u128) as u64,
    )
}

#[derive(Debug, Deserialize)]
struct RawAccount {
    #[serde(default, alias = "ID", alias = "id")]
    id: Option<serde_json::Value>,
    #[serde(default, alias = "Email", alias = "email")]
    email: Option<serde_json::Value>,
    #[serde(default, alias = "Name", alias = "name")]
    name: Option<serde_json::Value>,
    #[serde(
        default,
        alias = "FirstName",
        alias = "firstName",
        alias = "first_name",
        alias = "firstname"
    )]
    first_name: Option<serde_json::Value>,
    #[serde(
        default,
        alias = "LastName",
        alias = "lastName",
        alias = "last_name",
        alias = "lastname"
    )]
    last_name: Option<serde_json::Value>,
    #[serde(
        default,
        alias = "AvatarURL",
        alias = "avatarURL",
        alias = "avatar_url",
        alias = "avatarurl"
    )]
    avatar_url: Option<serde_json::Value>,
    #[serde(default, alias = "Plan", alias = "plan")]
    plan: Option<serde_json::Value>,
    #[serde(
        default,
        alias = "CreatedAt",
        alias = "createdAt",
        alias = "created_at",
        alias = "createdat"
    )]
    created_at: Option<serde_json::Value>,
}

fn parse_account(
    body: &serde_json::Value,
) -> Result<OllamaCloudAccountView, OllamaCloudFetchError> {
    let raw: RawAccount = serde_json::from_value(body.clone())
        .map_err(|_| OllamaCloudFetchError::invalid_response())?;
    let id = optional_json_string(raw.id, 256)?;
    let email = optional_json_string(raw.email, 320)?;
    let name = optional_json_string(raw.name, 256)?;
    let first_name = optional_json_string(raw.first_name, 256)?;
    let last_name = optional_json_string(raw.last_name, 256)?;
    let avatar_url = optional_json_string(raw.avatar_url, 2_048)?;
    let plan = optional_json_string(raw.plan, 128)?;
    let created_at_ms = optional_json_timestamp(raw.created_at);
    if id.is_none()
        && email.is_none()
        && name.is_none()
        && first_name.is_none()
        && last_name.is_none()
        && plan.is_none()
    {
        return Err(OllamaCloudFetchError::invalid_response());
    }
    Ok(OllamaCloudAccountView {
        id,
        email,
        name,
        first_name,
        last_name,
        avatar_url,
        plan,
        created_at_ms,
    })
}

#[derive(Debug, Default, Deserialize)]
struct RawUsage {
    #[serde(default)]
    activity: Option<RawActivity>,
    #[serde(default)]
    limits: RawLimits,
}

#[derive(Debug, Default, Deserialize)]
struct RawLimits {
    #[serde(default)]
    session: Option<RawLimit>,
    #[serde(default)]
    weekly: Option<RawLimit>,
}

#[derive(Debug, Deserialize)]
struct RawLimit {
    usage: f64,
    #[serde(default)]
    models: Vec<RawModelUsage>,
}

#[derive(Debug, Deserialize)]
struct RawModelUsage {
    name: String,
    #[serde(alias = "requestCount")]
    request_count: u64,
}

#[derive(Debug, Deserialize)]
struct RawActivity {
    #[serde(default)]
    cost: Option<String>,
    #[serde(default)]
    period: Option<RawPeriod>,
    #[serde(default)]
    models: Vec<RawModelUsage>,
}

#[derive(Debug, Deserialize)]
struct RawPeriod {
    #[serde(rename = "type", alias = "kind")]
    kind: String,
    #[serde(default, alias = "startingAt")]
    starting_at: Option<String>,
    #[serde(default, alias = "endingAt")]
    ending_at: Option<String>,
}

fn validate_week_history(history: &OllamaUsageHistory) -> Result<(), OllamaCloudFetchError> {
    let invalid = OllamaCloudFetchError::invalid_response;
    let utc = |s: &str| {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .filter(|d| d.offset().local_minus_utc() == 0)
            .ok_or_else(invalid)
    };
    let from = utc(&history.from)?;
    let until = utc(&history.until)?;
    if history.scope != "self"
        || history.range != "7d"
        || history.granularity != "day"
        || history.buckets.len() != 8
        || from.time() != chrono::NaiveTime::MIN
        || until
            .date_naive()
            .signed_duration_since(from.date_naive())
            .num_days()
            != 7
    {
        return Err(invalid());
    }
    for (i, bucket) in history.buckets.iter().enumerate() {
        let start = from
            .checked_add_days(chrono::Days::new(i as u64))
            .ok_or_else(invalid)?;
        let partial = i == 7;
        let end = if partial {
            until
        } else {
            start
                .checked_add_days(chrono::Days::new(1))
                .ok_or_else(invalid)?
        };
        if bucket.partial != partial
            || utc(&bucket.from)? != start
            || utc(&bucket.until)? != end
            || (start == end && bucket.totals.counts.request_count != 0)
        {
            return Err(invalid());
        }
    }
    // Legacy buckets may only have request counts. Missing optional counts
    // are unknown, and rounded dollar amounts are not integer counters.
    let counts = |c: &crate::domain::providers::ollama_cloud::OllamaUsageCounts| {
        [
            Some(c.request_count),
            c.input_tokens,
            c.cached_input_tokens,
            c.output_tokens,
        ]
    };
    for (i, total) in counts(&history.totals.counts).into_iter().enumerate() {
        let Some(total) = total else { continue };
        let sum = history
            .buckets
            .iter()
            .map(|b| counts(&b.totals.counts)[i].map(u128::from))
            .sum::<Option<u128>>();
        if sum.is_some_and(|sum| sum != u128::from(total)) {
            return Err(invalid());
        }
    }
    Ok(())
}

fn parse_usage(body: &serde_json::Value) -> Result<OllamaCloudUsageView, OllamaCloudFetchError> {
    if body
        .get("error")
        .is_some_and(|e| !e.is_null() && e != "" && e != false)
        || body
            .get("errors")
            .is_some_and(|e| !e.is_null() && !e.as_array().is_some_and(Vec::is_empty))
        || body["success"] == false
    {
        return Err(OllamaCloudFetchError::invalid_response());
    }
    if body.get("totals").is_some() || body.get("buckets").is_some() {
        let history: OllamaUsageHistory = serde_json::from_value(body.clone())
            .map_err(|_| OllamaCloudFetchError::invalid_response())?;
        if body.get("group_by").is_some_and(|v| v != "model") {
            return Err(OllamaCloudFetchError::invalid_response());
        }
        validate_week_history(&history)?;
        for totals in
            std::iter::once(&history.totals).chain(history.buckets.iter().map(|b| &b.totals))
        {
            if totals.groups.len() > OLLAMA_CLOUD_MAX_MODELS
                || totals.groups.iter().any(|g| {
                    g.model.is_empty()
                        || g.model.len() > 256
                        || g.model.chars().any(char::is_control)
                })
            {
                return Err(OllamaCloudFetchError::invalid_response());
            }
        }
        return Ok(OllamaCloudUsageView {
            history: Some(history),
            limits: vec![],
            activity: None,
        });
    }
    let raw: RawUsage = serde_json::from_value(body.clone())
        .map_err(|_| OllamaCloudFetchError::invalid_response())?;
    let mut limits = Vec::with_capacity(2);
    for (kind, limit) in [
        (OllamaCloudUsageWindowKind::Session, raw.limits.session),
        (OllamaCloudUsageWindowKind::Weekly, raw.limits.weekly),
    ] {
        let Some(limit) = limit else {
            continue;
        };
        if !limit.usage.is_finite() || !(0.0..=1.0).contains(&limit.usage) {
            return Err(OllamaCloudFetchError::invalid_response());
        }
        let (models, models_truncated) = normalize_models(limit.models)?;
        limits.push(OllamaCloudUsageWindow {
            kind,
            utilization: limit.usage * 100.0,
            models,
            models_truncated,
        });
    }
    let activity = raw.activity.map(normalize_activity).transpose()?;
    if limits.is_empty() && activity.is_none() {
        return Err(OllamaCloudFetchError::invalid_response());
    }
    Ok(OllamaCloudUsageView {
        limits,
        activity,
        history: None,
    })
}

fn parse_balance(body: &serde_json::Value) -> Result<OllamaCloudBalance, OllamaCloudFetchError> {
    let invalid = OllamaCloudFetchError::invalid_response;
    let money = |path: &str| {
        body.pointer(path)
            .and_then(serde_json::Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(invalid)
    };
    let timestamp = |path: &str| -> Result<String, OllamaCloudFetchError> {
        let value = body
            .pointer(path)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(invalid)?;
        parse_timestamp(value)?;
        Ok(value.to_owned())
    };
    let window = |name| -> Result<OllamaBalanceWindow, OllamaCloudFetchError> {
        let remaining_percent = money(&format!("/included/{name}/remaining_percent"))?;
        if !(0.0..=100.0).contains(&remaining_percent) {
            return Err(invalid());
        }
        Ok(OllamaBalanceWindow {
            remaining_percent,
            resets_at: timestamp(&format!("/included/{name}/resets_at"))?,
        })
    };
    let included = if body.pointer("/included/session").is_some()
        || body.pointer("/included/weekly").is_some()
    {
        if body.pointer("/included/balance_usd").is_some() {
            return Err(invalid());
        }
        OllamaIncludedBalance::Windows {
            session: Some(window("session")?),
            weekly: Some(window("weekly")?),
        }
    } else {
        let from = timestamp("/included/period/from")?;
        let until = timestamp("/included/period/until")?;
        if parse_timestamp(&from)? >= parse_timestamp(&until)? {
            return Err(invalid());
        }
        OllamaIncludedBalance::Credits {
            balance_usd: money("/included/balance_usd")?,
            allowance_usd: money("/included/allowance_usd")?,
            from,
            until,
        }
    };
    Ok(OllamaCloudBalance {
        included: Some(included),
        purchased_usd: money("/purchased/balance_usd")?,
    })
}

fn normalize_activity(raw: RawActivity) -> Result<OllamaCloudActivityView, OllamaCloudFetchError> {
    let cost = raw
        .cost
        .map(|value| {
            let value = value.trim();
            if value.is_empty()
                || value.len() > 64
                || !value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'+'))
            {
                return Err(OllamaCloudFetchError::invalid_response());
            }
            Ok(value.to_string())
        })
        .transpose()?;
    let period = raw
        .period
        .map(|period| {
            Ok(OllamaCloudActivityPeriod {
                kind: required_string(Some(period.kind), 64)?,
                starting_at_ms: period
                    .starting_at
                    .map(|value| parse_timestamp(&value))
                    .transpose()?,
                ending_at_ms: period
                    .ending_at
                    .map(|value| parse_timestamp(&value))
                    .transpose()?,
            })
        })
        .transpose()?;
    let (models, models_truncated) = normalize_models(raw.models)?;
    Ok(OllamaCloudActivityView {
        cost,
        period,
        models,
        models_truncated,
    })
}

fn normalize_models(
    raw: Vec<RawModelUsage>,
) -> Result<(Vec<OllamaCloudModelUsage>, bool), OllamaCloudFetchError> {
    let models_truncated = raw.len() > OLLAMA_CLOUD_MAX_MODELS;
    let models = raw
        .into_iter()
        .take(OLLAMA_CLOUD_MAX_MODELS)
        .map(|item| {
            if item.request_count > MAX_SAFE_INTEGER {
                return Err(OllamaCloudFetchError::invalid_response());
            }
            Ok(OllamaCloudModelUsage {
                name: required_string(Some(item.name), 256)?,
                request_count: item.request_count,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((models, models_truncated))
}

fn required_string(value: Option<String>, max_len: usize) -> Result<String, OllamaCloudFetchError> {
    optional_string(value, max_len)?.ok_or_else(OllamaCloudFetchError::invalid_response)
}

fn optional_string(
    value: Option<String>,
    max_len: usize,
) -> Result<Option<String>, OllamaCloudFetchError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > max_len || value.chars().any(char::is_control) {
        return Err(OllamaCloudFetchError::invalid_response());
    }
    Ok(Some(value.to_string()))
}

fn optional_json_string(
    value: Option<serde_json::Value>,
    max_len: usize,
) -> Result<Option<String>, OllamaCloudFetchError> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => optional_string(Some(value), max_len),
        Some(_) => Ok(None),
    }
}

fn optional_json_timestamp(value: Option<serde_json::Value>) -> Option<i64> {
    match value {
        Some(serde_json::Value::String(value)) => parse_timestamp(&value).ok(),
        _ => None,
    }
}

fn parse_timestamp(value: &str) -> Result<i64, OllamaCloudFetchError> {
    DateTime::parse_from_rfc3339(value.trim())
        .map(|value| value.timestamp_millis())
        .map_err(|_| OllamaCloudFetchError::invalid_response())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::HeaderMap as AxumHeaderMap;
    use axum::response::Redirect;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use tokio::sync::Mutex;

    use super::*;

    struct RecordedRequest {
        method: String,
        authorization: String,
        content_type: String,
        content_length: String,
    }

    #[derive(Clone, Default)]
    struct RequestLog(Arc<Mutex<Vec<RecordedRequest>>>);

    async fn me(
        State(log): State<RequestLog>,
        headers: AxumHeaderMap,
    ) -> (StatusCode, Json<serde_json::Value>) {
        log.0.lock().await.push(RecordedRequest {
            method: "POST".to_string(),
            authorization: headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string(),
            content_type: headers
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string(),
            content_length: headers
                .get(CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string(),
        });
        (
            StatusCode::CREATED,
            Json(json!({
                "ID": "account-1",
                "CreatedAt": "2026-06-21T08:39:00.256543Z",
                "Email": "owner@example.com",
                "Name": "owner",
                "Plan": "free"
            })),
        )
    }

    async fn usage(
        State(log): State<RequestLog>,
        headers: AxumHeaderMap,
    ) -> Json<serde_json::Value> {
        log.0.lock().await.push(RecordedRequest {
            method: "GET".to_string(),
            authorization: headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_string(),
            content_type: String::new(),
            content_length: String::new(),
        });
        Json(json!({
            "activity": {
                "cost": "0.00000",
                "period": {
                    "type": "last_4_weeks",
                    "starting_at": "2026-07-20T00:00:00Z",
                    "ending_at": "2026-08-14T09:47:44.37299543Z"
                },
                "models": []
            },
            "limits": {
                "session": {"usage": 0, "models": [{"name": "gpt-oss:120b", "request_count": 1}]},
                "weekly": {"usage": 0.25, "models": [{"name": "gpt-oss:120b", "request_count": 6}]}
            }
        }))
    }

    async fn test_server(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (format!("http://{addr}"), server)
    }

    #[tokio::test]
    async fn ollama_device_and_cloud_key_filter_each_balance_window_at_its_boundary() {
        let boundary = 1_798_761_600_000_i64;
        let end = DateTime::from_timestamp_millis(boundary)
            .unwrap()
            .to_rfc3339();
        let from = DateTime::from_timestamp_millis(boundary - 31 * 86_400_000)
            .unwrap()
            .to_rfc3339();
        let later = DateTime::from_timestamp_millis(boundary + 60_000)
            .unwrap()
            .to_rfc3339();
        let mut key = DeviceKey::generate();
        key.bind(&uuid::Uuid::new_v4().to_string()).unwrap();
        for device in [true, false] {
            for included in [
                json!({"balance_usd":25,"allowance_usd":100,"period":{"from":from,"until":end}}),
                json!({"session":{"remaining_percent":50,"resets_at":end},"weekly":{"remaining_percent":25,"resets_at":later}}),
            ] {
                let legacy = included["weekly"].is_object();
                let router = Router::new().route(
                    OLLAMA_BALANCE_PATH,
                    get(move |headers: AxumHeaderMap| async move {
                        assert_eq!(headers[AUTHORIZATION] == "Bearer test-key", !device);
                        Json(json!({"included":included,"purchased":{"balance_usd":10}}))
                    }),
                );
                let (origin, server) = test_server(router).await;
                let client = OllamaCloudClient::for_test_origin(&origin).unwrap();
                let auth = if device {
                    OllamaAuth::Device(&key)
                } else {
                    OllamaAuth::ApiKey("test-key")
                };
                let raw = client
                    .read_section(
                        Method::GET,
                        &client.balance_endpoint,
                        &auth,
                        None,
                        parse_balance,
                    )
                    .await
                    .unwrap();
                for delta in [-500, 0, 1000, 60_000] {
                    let mut data = raw.clone();
                    data.retain_current(boundary - 1000, boundary + delta);
                    let public = serde_json::to_value(data).unwrap();
                    assert_eq!(public["purchasedUsd"], 10.);
                    assert_eq!(
                        public["included"].is_object(),
                        delta < 0 || legacy && delta < 60_000
                    );
                    if legacy {
                        assert_eq!(public["included"]["session"].is_object(), delta < 0);
                        assert_eq!(public["included"]["weekly"].is_object(), delta < 60_000);
                    } else {
                        let mut future = raw.clone();
                        future.retain_current(boundary - 32 * 86_400_000, boundary - 1);
                        assert!(future.included.is_none());
                    }
                }
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn fetch_uses_exact_methods_paths_and_bearer_header() {
        let log = RequestLog::default();
        let router = Router::new()
            .route(OLLAMA_ME_PATH, post(me))
            .route(OLLAMA_USAGE_PATH, get(usage))
            .with_state(log.clone());
        let (origin, server) = test_server(router).await;
        let result = OllamaCloudClient::for_test_origin(&origin)
            .unwrap()
            .fetch("free-test-key")
            .await;
        assert_eq!(result.account.unwrap().plan.as_deref(), Some("free"));
        let usage = result.usage.unwrap();
        assert_eq!(usage.limits[0].utilization, 0.0);
        assert_eq!(usage.limits[1].utilization, 25.0);
        assert_eq!(usage.limits[0].models[0].name, "gpt-oss:120b");
        let requests = log.0.lock().await;
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().any(|item| item.method == "POST"
            && item.authorization == "Bearer free-test-key"
            && item.content_type == "application/json"
            && item.content_length == "0"));
        assert!(requests
            .iter()
            .any(|item| item.method == "GET" && item.authorization == "Bearer free-test-key"));
        server.abort();
    }

    fn seven_day_fixture() -> serde_json::Value {
        let first = chrono::DateTime::parse_from_rfc3339("2024-02-25T00:00:00Z").unwrap();
        let stamp = |day| (first + chrono::Days::new(day)).to_rfc3339();
        let until = "2024-03-03T09:30:00Z";
        let buckets = (0..8)
            .map(|i| {
                json!({"from":stamp(i),"until":if i==7 {until.to_owned()} else {stamp(i+1)},
            "partial":i==7,"request_count":if i==3 {15} else {0}})
            })
            .collect::<Vec<_>>();
        json!({"range":"7d","scope":"self","granularity":"day","from":stamp(0),"until":until,
            "totals":{"request_count":15,"usage_usd":0.01718,"input_tokens":106000,"groups":[{"model":"m","request_count":2}],"remainder":{"request_count":13}},
            "buckets":buckets})
    }

    #[test]
    fn ollama_history_requires_seven_complete_utc_days_and_the_current_partial_day() {
        for case in [
            "swapped", "overlap", "missing", "range", "partial", "last", "empty", "sum", "outside",
            "failure", "until", "group", "tokens",
        ] {
            let mut v = seven_day_fixture();
            match case {
                "swapped" => v["buckets"].as_array_mut().unwrap().swap(0, 1),
                "overlap" => v["buckets"][1]["from"] = v["buckets"][0]["from"].clone(),
                "missing" => {
                    v["buckets"].as_array_mut().unwrap().remove(3);
                }
                "range" => v["range"] = json!("30d"),
                "partial" => v["buckets"][0]["partial"] = json!(true),
                "last" => v["buckets"][7]["partial"] = json!(false),
                "empty" => v["buckets"] = json!([]),
                "sum" => v["totals"]["request_count"] = json!(2),
                "outside" => v["buckets"][0]["from"] = json!("2024-02-23T00:00:00Z"),
                "failure" => v["error"] = json!("denied"),
                "until" => v["until"] = json!("2024-03-03T10:00:00Z"),
                "group" => v["group_by"] = json!("team"),
                "tokens" => {
                    for b in v["buckets"].as_array_mut().unwrap() {
                        b["input_tokens"] = json!(0);
                    }
                }
                _ => unreachable!(),
            }
            assert!(parse_usage(&v).is_err(), "{case}");
        }
        let mut v = seven_day_fixture();
        v["until"] = json!("2024-03-03T00:00:00Z");
        v["buckets"][7]["until"] = v["until"].clone();
        assert!(parse_usage(&v).is_ok());
    }

    #[test]
    fn official_usage_and_both_balance_shapes_preserve_units_and_missing_values() {
        let from = "2026-09-15T09:30:00Z";
        let until = "2026-10-15T09:30:00Z";
        let view = parse_usage(&seven_day_fixture()).unwrap().history.unwrap();
        assert_eq!(view.totals.counts.usage_usd, Some(0.01718));
        assert_eq!(view.totals.groups[0].counts.usage_usd, None);
        assert_eq!(view.buckets[0].totals.counts.request_count, 0);
        let new=parse_balance(&json!({"included":{"balance_usd":72.5,"allowance_usd":100,"period":{"from":from,"until":until}},"purchased":{"balance_usd":25}})).unwrap();
        assert_eq!(new.purchased_usd, 25.0);
        assert!(matches!(
            new.included.unwrap(),
            OllamaIncludedBalance::Credits {
                balance_usd: 72.5,
                allowance_usd: 100.0,
                ..
            }
        ));
        let mut legacy = json!({"included":{"session":{"remaining_percent":75,"resets_at":until},"weekly":{"remaining_percent":0,"resets_at":until}},"purchased":{"balance_usd":0}});
        let old = parse_balance(&legacy).unwrap();
        assert!(
            matches!(old.included,Some(OllamaIncludedBalance::Windows{session:Some(session),weekly:Some(weekly)}) if session.remaining_percent==75.0 && weekly.remaining_percent==0.0)
        );
        assert_eq!(old.purchased_usd, 0.0);
        legacy["included"]["weekly"]["remaining_percent"] = json!(101);
        assert!(parse_balance(&legacy).is_err());
        assert!(parse_balance(&json!({"purchased":{}})).is_err());
    }

    #[tokio::test]
    async fn ollama_bad_history_does_not_poison_a_valid_balance_on_either_credential() {
        for device in [true, false] {
            let id = uuid::Uuid::new_v4().to_string();
            let mut key = DeviceKey::generate();
            key.bind(&id).unwrap();
            let account =
                parse_account(&json!({"ID":id,"Email":"example@example.invalid"})).unwrap();
            let router = Router::new()
                .route(
                    OLLAMA_USAGE_PATH,
                    get(
                        move |headers: AxumHeaderMap, uri: axum::http::Uri| async move {
                            assert_eq!(headers[AUTHORIZATION] == "Bearer test-key", !device);
                            let query = uri.query().unwrap();
                            if device {
                                let timestamp =
                                    query.strip_prefix("group_by=model&range=7d&ts=").unwrap();
                                assert!(timestamp.parse::<u64>().is_ok());
                            } else {
                                assert_eq!(query, "range=7d&group_by=model");
                            }
                            let mut bad = seven_day_fixture();
                            bad["buckets"].as_array_mut().unwrap().swap(0, 1);
                            Json(bad)
                        },
                    ),
                )
                .route(
                    OLLAMA_BALANCE_PATH,
                    get(move |headers: AxumHeaderMap| async move {
                        assert_eq!(headers[AUTHORIZATION] == "Bearer test-key", !device);
                        Json(json!({"included":{"balance_usd":6,"allowance_usd":10,
                        "period":{"from":"2024-02-01T00:00:00Z","until":"2024-03-01T00:00:00Z"}},
                        "purchased":{"balance_usd":12}}))
                    }),
                );
            let (origin, server) = test_server(router).await;
            let client = OllamaCloudClient::for_test_origin(&origin).unwrap();
            let auth = if device {
                OllamaAuth::Device(&key)
            } else {
                OllamaAuth::ApiKey("test-key")
            };
            let result = client
                .fetch_sections(auth, Default::default(), None, Ok(account))
                .await;
            assert_eq!(
                result.usage.unwrap_err().kind,
                OllamaCloudErrorKind::InvalidResponse
            );
            assert_eq!(result.balance.unwrap().purchased_usd, 12.);
            server.abort();
        }
    }

    #[test]
    fn account_parser_accepts_case_variants_and_missing_optional_free_fields() {
        let upper = parse_account(&json!({
            "ID": "one",
            "CreatedAt": "2026-06-21T08:39:00.256543Z",
            "Email": "a@example.com",
            "Name": "owner",
            "Bio": "",
            "AvatarURL": "/public/avatar.png",
            "FirstName": "",
            "LastName": "",
            "Links": [],
            "Plan": "free"
        }))
        .unwrap();
        assert_eq!(upper.id.as_deref(), Some("one"));
        assert_eq!(upper.email.as_deref(), Some("a@example.com"));
        assert_eq!(upper.plan.as_deref(), Some("free"));
        let lower = parse_account(&json!({
            "id": "two",
            "createdat": "2026-08-14T00:00:00Z",
            "firstname": "First",
            "lastname": "Last",
            "avatarurl": "/public/avatar.png",
            "plan": "free"
        }))
        .unwrap();
        assert_eq!(lower.id.as_deref(), Some("two"));
        assert_eq!(lower.first_name.as_deref(), Some("First"));
        assert_eq!(lower.plan.as_deref(), Some("free"));

        let drifted_optional_fields = parse_account(&json!({
            "id": {"future": "shape"},
            "created_at": 1786700000,
            "plan": "free"
        }))
        .unwrap();
        assert!(drifted_optional_fields.id.is_none());
        assert!(drifted_optional_fields.created_at_ms.is_none());
        assert_eq!(drifted_optional_fields.plan.as_deref(), Some("free"));

        assert_eq!(
            parse_account(&json!({"unrecognized": true}))
                .unwrap_err()
                .kind,
            OllamaCloudErrorKind::InvalidResponse
        );
    }

    #[test]
    fn usage_parser_accepts_zero_fraction_and_one_but_rejects_invalid_ratios() {
        for (ratio, expected) in [(0.0, 0.0), (0.125, 12.5), (1.0, 100.0)] {
            let parsed = parse_usage(&json!({
                "limits": {"session": {"usage": ratio, "models": []}}
            }))
            .unwrap();
            assert_eq!(parsed.limits[0].utilization, expected);
        }
        for ratio in [-0.01, 1.01] {
            let error = parse_usage(&json!({
                "limits": {"weekly": {"usage": ratio, "models": []}}
            }))
            .unwrap_err();
            assert_eq!(error.kind, OllamaCloudErrorKind::InvalidResponse);
        }
    }

    #[test]
    fn only_retryable_failures_permit_stale_data_and_retry_after_is_js_safe() {
        assert!(OllamaCloudFetchError::transient().permits_stale());
        assert!(OllamaCloudFetchError::rate_limited(None).permits_stale());
        assert!(!OllamaCloudFetchError::authentication().permits_stale());
        assert!(!OllamaCloudFetchError::invalid_response().permits_stale());

        let mut headers = HeaderMap::new();
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("18446744073709551615"),
        );
        assert_eq!(retry_after_ms(&headers), Some(MAX_SAFE_INTEGER));
    }

    #[test]
    fn model_lists_are_bounded_without_rewriting_cloud_aliases() {
        let models = (0..OLLAMA_CLOUD_MAX_MODELS + 5)
            .map(|index| json!({"name": format!("gpt-oss:{index}-cloud"), "request_count": index}))
            .collect::<Vec<_>>();
        let parsed = parse_usage(&json!({
            "limits": {"weekly": {"usage": 0, "models": models}}
        }))
        .unwrap();
        assert_eq!(parsed.limits[0].models.len(), OLLAMA_CLOUD_MAX_MODELS);
        assert!(parsed.limits[0].models_truncated);
        assert_eq!(parsed.limits[0].models[0].name, "gpt-oss:0-cloud");
    }

    #[tokio::test]
    async fn ollama_cloud_distinct_keys_share_only_the_verified_subjects_backoff() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = calls.clone();
        let router = Router::new()
            .route(
                OLLAMA_ME_PATH,
                post(|headers: AxumHeaderMap| async move {
                    let id = if headers[AUTHORIZATION] == "Bearer other" {
                        "b"
                    } else {
                        "a"
                    };
                    Json(json!({"ID":id,"Email":"shared@example.invalid"}))
                }),
            )
            .route(
                OLLAMA_USAGE_PATH,
                get(move || {
                    n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async { (StatusCode::TOO_MANY_REQUESTS, [(RETRY_AFTER, "80")]) }
                }),
            )
            .route(
                OLLAMA_BALANCE_PATH,
                get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let (origin, server) = test_server(router).await;
        let client = OllamaCloudClient::for_test_origin(&origin).unwrap();
        for key in ["first", "second", "other"] {
            let result = client.clone().fetch(key).await;
            assert_eq!(
                result.usage.unwrap_err().kind,
                OllamaCloudErrorKind::RateLimited
            );
            assert_eq!(
                result.balance.unwrap_err().kind,
                OllamaCloudErrorKind::Transient
            );
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let router = Router::new()
            .route(
                OLLAMA_ME_PATH,
                post(|| async { Redirect::temporary("/elsewhere") }),
            )
            .route(
                OLLAMA_USAGE_PATH,
                get(|| async { Redirect::temporary("/elsewhere") }),
            )
            .route(
                "/elsewhere",
                get(|| async { Json(json!({"ID": "leaked"})) }),
            );
        let (origin, server) = test_server(router).await;
        let result = OllamaCloudClient::for_test_origin(&origin)
            .unwrap()
            .fetch("free-test-key")
            .await;
        assert_eq!(
            result.account.unwrap_err().kind,
            OllamaCloudErrorKind::InvalidResponse
        );
        assert_eq!(
            result.usage.unwrap_err().kind,
            OllamaCloudErrorKind::InvalidResponse
        );
        server.abort();
    }

    #[tokio::test]
    async fn status_failures_are_classified_without_exposing_response_bodies() {
        let router = Router::new()
            .route(
                OLLAMA_ME_PATH,
                post(|| async { (StatusCode::UNAUTHORIZED, "secret upstream detail") }),
            )
            .route(
                OLLAMA_USAGE_PATH,
                get(|| async {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(RETRY_AFTER, "12")],
                        "another secret detail",
                    )
                }),
            );
        let (origin, server) = test_server(router).await;
        let result = OllamaCloudClient::for_test_origin(&origin)
            .unwrap()
            .fetch("free-test-key")
            .await;
        let account = result.account.unwrap_err();
        assert_eq!(account.kind, OllamaCloudErrorKind::Authentication);
        assert!(!account.to_string().contains("secret"));
        let usage = result.usage.unwrap_err();
        assert_eq!(usage.kind, OllamaCloudErrorKind::Authentication);
        assert_eq!(
            result.balance.unwrap_err().kind,
            OllamaCloudErrorKind::Authentication
        );
        // The same endpoint still classifies rate limits for an authorized subject.
        let client = OllamaCloudClient::for_test_origin(&origin).unwrap();
        let usage = client
            .quota_section(
                Resource::Usage,
                Some("authorized"),
                &OllamaAuth::ApiKey("synthetic"),
                None,
                parse_usage,
            )
            .await
            .unwrap_err();
        assert_eq!(usage.kind, OllamaCloudErrorKind::RateLimited);
        assert_eq!(usage.retry_after_ms, Some(12_000));
        assert!(!usage.to_string().contains("secret"));
        server.abort();
    }

    #[tokio::test]
    async fn malformed_and_oversized_responses_are_invalid() {
        let oversized = "x".repeat(MAX_OLLAMA_RESPONSE_BYTES + 1);
        let router = Router::new()
            .route(OLLAMA_ME_PATH, post(|| async { "not json" }))
            .route(
                OLLAMA_USAGE_PATH,
                get(move || {
                    let oversized = oversized.clone();
                    async move { oversized }
                }),
            );
        let (origin, server) = test_server(router).await;
        let result = OllamaCloudClient::for_test_origin(&origin)
            .unwrap()
            .fetch("free-test-key")
            .await;
        assert_eq!(
            result.account.unwrap_err().kind,
            OllamaCloudErrorKind::InvalidResponse
        );
        assert_eq!(
            result.usage.unwrap_err().kind,
            OllamaCloudErrorKind::InvalidResponse
        );
        server.abort();
    }

    #[tokio::test]
    #[ignore = "requires OLLAMA_API_KEY and live Ollama Cloud access"]
    async fn ollama_cloud_live_account_usage_from_env() {
        let api_key = Zeroizing::new(
            std::env::var("OLLAMA_API_KEY")
                .expect("OLLAMA_API_KEY must be set for the ignored live smoke"),
        );
        assert!(
            !api_key.trim().is_empty(),
            "OLLAMA_API_KEY must not be empty"
        );

        let result = OllamaCloudClient::official()
            .expect("build official Ollama Cloud client")
            .fetch(&api_key)
            .await;
        let account = result.account.expect("fetch live Ollama account");
        let usage = result.usage.expect("fetch live Ollama usage");
        assert!(
            account.id.is_some()
                || account.email.is_some()
                || account.name.is_some()
                || account.plan.is_some()
        );
        assert!(usage.history.is_some() || !usage.limits.is_empty() || usage.activity.is_some());
        result.balance.expect("fetch live Ollama balance");
    }
    // Deliberately opt-in: all three hosted requests consume the same user's entitlement.
    #[tokio::test]
    #[ignore = "requires OLLAMA_API_KEY and an entitled OLLAMA_LIVE_MODEL"]
    async fn ollama_hosted_native_live() {
        let key = Zeroizing::new(std::env::var("OLLAMA_API_KEY").expect("set OLLAMA_API_KEY"));
        let model = std::env::var("OLLAMA_LIVE_MODEL").expect("set OLLAMA_LIVE_MODEL");
        assert!(!model.trim().is_empty());
        let client = OllamaCloudClient::official().unwrap();
        let cases = [
            (
                "/v1/chat/completions",
                json!({"model":model,"messages":[{"role":"user","content":"Reply OK."}],"stream":false}),
                "/choices/0/message",
            ),
            (
                "/v1/messages",
                json!({"model":model,"messages":[{"role":"user","content":"Reply OK."}],"max_tokens":128,"stream":false}),
                "/content",
            ),
            (
                "/v1/responses",
                json!({"model":model,"input":"Reply OK.","stream":false}),
                "/output",
            ),
        ];
        let mut failed = Vec::new();
        for (path, body, expected) in cases {
            let mut response = client
                .http
                .post(format!("{OLLAMA_CLOUD_ORIGIN}{path}"))
                .header(AUTHORIZATION, authorization_value(&key).unwrap())
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .timeout(Duration::from_secs(90))
                .send()
                .await
                .unwrap();
            let status = response.status();
            let bytes = crate::infra::http::read_response_body_limited(
                &mut response,
                MAX_OLLAMA_RESPONSE_BYTES,
            )
            .await
            .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
            if !status.is_success() || value.pointer(expected).is_none() {
                failed.push((path, status));
            }
        }
        assert!(
            failed.is_empty(),
            "Hosted contract unavailable for selected account/model: {failed:?}"
        );
    }
}
