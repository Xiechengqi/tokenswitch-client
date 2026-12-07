use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use bytes::Bytes;
use reqwest::Method;
use serde_json::{json, Value};

use crate::domain::accounts::agy_project::{
    self, PaidTier, ProjectEligibility, ProjectOrigin, ProjectStatus,
};
use crate::domain::providers::gemini_ingress::native_model_id;
use crate::infra::http::read_response_body_limited;

use super::adapters::{gemini_action, AdapterRequest, GeminiRouteAction};
use super::router::ProxyRoute;
use super::{join_url, ProxyError};

pub(crate) mod aicode;

pub(crate) type AntigravityModels = Vec<(String, Option<String>)>;

#[derive(Clone)]
pub(crate) enum AntigravityRoute {
    AICode(Arc<aicode::Grant>),
    Project {
        origin: ProjectOrigin,
        id: String,
        catalog: Arc<AntigravityModels>,
    },
    Projectless {
        origin: ProjectOrigin,
        catalog: Arc<AntigravityModels>,
    },
}

impl std::fmt::Debug for AntigravityRoute {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::AICode(_) => "AntigravityRoute::AICode",
            Self::Project { .. } => "AntigravityRoute::Project",
            Self::Projectless { .. } => "AntigravityRoute::Projectless",
        })
    }
}

impl AntigravityRoute {
    pub(crate) fn cloud_code_origin(&self) -> Option<ProjectOrigin> {
        match self {
            Self::Project { origin, .. } | Self::Projectless { origin, .. } => Some(*origin),
            Self::AICode(_) => None,
        }
    }

    pub(crate) fn models(&self) -> AntigravityModels {
        match self {
            Self::AICode(grant) => grant.models(),
            Self::Project { catalog, .. } | Self::Projectless { catalog, .. } => {
                catalog.as_ref().clone()
            }
        }
    }
}

pub(crate) const MODELS_PATH: &str = "/v1internal:fetchAvailableModels";
const LOAD_PROJECT_PATH: &str = "/v1internal:loadCodeAssist";
const ONBOARD_PROJECT_PATH: &str = "/v1internal:onboardUser";
const MAX_CONTROL_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_MODELS: usize = 512;

pub(super) fn route_action(
    route: ProxyRoute,
    path: Option<&str>,
) -> Result<GeminiRouteAction, ProxyError> {
    match route {
        ProxyRoute::Gemini => match path.and_then(gemini_action) {
            Some("generateContent") => Ok(GeminiRouteAction::GenerateContent),
            Some("streamGenerateContent") => Ok(GeminiRouteAction::StreamGenerateContent),
            Some("countTokens") => Ok(GeminiRouteAction::CountTokens),
            _ => Err(ProxyError::bad_request(
                "unsupported Antigravity Gemini action",
            )),
        },
        _ => Err(ProxyError::bad_request("unsupported Antigravity API route")),
    }
}

pub(super) fn endpoint(origin: &str, action: GeminiRouteAction) -> String {
    let path = match action {
        GeminiRouteAction::GenerateContent => "/v1internal:generateContent",
        GeminiRouteAction::StreamGenerateContent => "/v1internal:streamGenerateContent?alt=sse",
        GeminiRouteAction::CountTokens => "/v1internal:countTokens",
    };
    join_url(origin, path)
}

fn request_model(request: &AdapterRequest) -> Result<&str, ProxyError> {
    request
        .actual_model
        .as_deref()
        .or(request.model.as_deref())
        .and_then(native_model_id)
        .ok_or_else(|| ProxyError::bad_request("Antigravity requires a model ID"))
}

pub(super) fn wrap_request(
    request: &mut AdapterRequest,
    authorization: Option<&AntigravityRoute>,
) -> Result<(), ProxyError> {
    let model = request_model(request)?;
    let mut inner = serde_json::from_slice::<Value>(&request.body)
        .map_err(|_| ProxyError::bad_request("Antigravity request must be a JSON object"))?;
    let object = inner
        .as_object_mut()
        .ok_or_else(|| ProxyError::bad_request("Antigravity request must be a JSON object"))?;
    for field in ["model", "project", "stream"] {
        object.remove(field);
    }
    let body = if request.is_gemini_count_tokens() {
        if let Some(nested) = object
            .remove("generateContentRequest")
            .or_else(|| object.remove("generate_content_request"))
        {
            inner = nested;
        }
        let object = inner.as_object_mut().ok_or_else(|| {
            ProxyError::bad_request("Antigravity token count request must be an object")
        })?;
        object.insert("model".into(), json!(format!("models/{model}")));
        object.remove("safetySettings");
        request.stream_requested = false;
        request.upstream_stream_requested = false;
        json!({ "request": inner })
    } else {
        let mut body = json!({
            "model": model,
            "request": inner,
            "requestId": format!("agent-{:032x}", rand::random::<u128>()),
            "userAgent": "antigravity",
        });
        match authorization {
            Some(AntigravityRoute::Project { id, .. }) => {
                body["project"] = json!(id);
                body["requestType"] = json!("agent");
            }
            Some(AntigravityRoute::Projectless { catalog, .. }) => {
                if !catalog.iter().any(|(id, _)| id == model) {
                    return Err(ProxyError::bad_request(
                        "Model is unavailable for this Antigravity account without a Project",
                    ));
                }
                if body
                    .pointer("/request/tools")
                    .and_then(Value::as_array)
                    .is_some_and(|tools| !tools.is_empty())
                    || body
                        .pointer("/request/contents")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|content| content.get("parts").and_then(Value::as_array))
                        .flatten()
                        .any(|part| {
                            [
                                "functionCall",
                                "functionResponse",
                                "function_call",
                                "function_response",
                            ]
                            .iter()
                            .any(|field| part.get(field).is_some())
                        })
                {
                    body["requestType"] = json!("agent");
                }
            }
            _ => {
                return Err(ProxyError::bad_gateway(
                    "missing Antigravity generation authorization",
                ))
            }
        }
        body
    };
    request.body = Bytes::from(
        serde_json::to_vec(&body)
            .map_err(|_| ProxyError::bad_request("could not encode Antigravity request"))?,
    );
    Ok(())
}

#[derive(Debug)]
pub(crate) struct ProjectLookup {
    pub(crate) origin: ProjectOrigin,
    pub(crate) eligibility: ProjectEligibility,
    pub(crate) paid_tier: PaidTier,
    project_reported: bool,
}

impl ProjectLookup {
    pub(crate) fn append_catalog_denial_context(&self, message: &mut String, used_project: bool) {
        let project_context = if used_project {
            " The catalog request used the Project assigned by Google."
        } else if matches!(self.eligibility, ProjectEligibility::Ready(_)) {
            " The catalog request omitted the Google-assigned Project while a saved operation was pending."
        } else if self.project_reported {
            " Google returned a Project field without a supported identifier. The catalog request omitted Project."
        } else {
            " The Cloud Code lookup returned no Project. The catalog request omitted Project."
        };
        message.push_str(project_context);
        match &self.paid_tier {
            PaidTier::Granted(tier) => {
                message.push_str(&format!(
                    " The Cloud Code lookup confirmed paid tier {tier}."
                ));
            }
            PaidTier::Denied(_) => message.push_str(" Google denied the Cloud Code paid tier."),
            PaidTier::Unavailable => {
                message.push_str(" The Cloud Code lookup returned no recognized paid tier.");
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectLookupMode {
    Discovery,
    Eligibility,
}

pub(crate) async fn lookup_project(
    client: &reqwest::Client,
    bearer: &str,
    mode: ProjectLookupMode,
    timeout: Duration,
) -> Result<ProjectLookup, ControlFailure> {
    if timeout.is_zero() {
        return Err(ControlFailure::unavailable(ProxyError {
            status: StatusCode::GATEWAY_TIMEOUT,
            message: "Antigravity discovery timed out".into(),
        }));
    }
    let started = Instant::now();
    let mut body = json!({"metadata": {"ideType": "ANTIGRAVITY"}});
    if mode == ProjectLookupMode::Eligibility {
        body["mode"] = json!("FULL_ELIGIBILITY_CHECK");
    }
    let mut origin = ProjectOrigin::Daily;
    let loaded = control_json(
        client,
        Method::POST,
        origin.url(),
        LOAD_PROJECT_PATH,
        bearer,
        Some(&body),
        timeout / 2,
    )
    .await;
    let remaining = timeout.saturating_sub(started.elapsed());
    let value = match loaded {
        Err(error) if !remaining.is_zero() && error.retry_lookup => {
            origin = ProjectOrigin::Production;
            control_json(
                client,
                Method::POST,
                origin.url(),
                LOAD_PROJECT_PATH,
                bearer,
                Some(&body),
                remaining,
            )
            .await
        }
        result => result,
    };
    value.and_then(|value| {
        let value = unwrap_response(value).map_err(ControlFailure::unavailable)?;
        let eligibility = agy_project::assess(&value)
            .map_err(|message| ControlFailure::unavailable(ProxyError::bad_gateway(message)))?;
        let paid_tier = match eligibility {
            ProjectEligibility::Ineligible | ProjectEligibility::ValidationRequired => {
                PaidTier::Denied(eligibility.status())
            }
            _ => agy_project::paid_tier(&value)
                .map_err(|message| ControlFailure::unavailable(ProxyError::bad_gateway(message)))?,
        };
        Ok(ProjectLookup {
            origin,
            eligibility,
            paid_tier,
            project_reported: agy_project::has_reported_project(&value),
        })
    })
}

pub(crate) fn project_error(status: ProjectStatus) -> ProxyError {
    let message = match status {
        ProjectStatus::ValidationRequired => "Google requires Antigravity project validation. Open the official Antigravity app with this Google account to complete validation.",
        ProjectStatus::Ineligible => "Google reports that the account or selected tier is ineligible for Antigravity.",
        ProjectStatus::Provisioning | ProjectStatus::ConfirmationPending => "Antigravity project setup is awaiting Google confirmation. Check its Project from the Client authentication settings.",
        _ => "Google has not confirmed an available Antigravity model route for this authorization.",
    };
    ProxyError {
        status: StatusCode::FORBIDDEN,
        message: message.into(),
    }
}

pub(crate) async fn models(
    client: &reqwest::Client,
    origin: &str,
    bearer: &str,
    project: Option<&str>,
    timeout: Duration,
) -> Result<AntigravityModels, ControlFailure> {
    let body = project.map_or_else(|| json!({}), |project| json!({ "project": project }));
    let catalog = control_json(
        client,
        Method::POST,
        origin,
        MODELS_PATH,
        bearer,
        Some(&body),
        timeout,
    )
    .await?;
    let catalog = unwrap_response(catalog).map_err(ControlFailure::unavailable)?;
    let rows = catalog
        .get("models")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ControlFailure::unavailable(ProxyError::bad_gateway(
                "invalid Antigravity model catalog",
            ))
        })?;
    if rows.len() > MAX_MODELS {
        return Err(ControlFailure::unavailable(ProxyError::bad_gateway(
            "Antigravity model catalog exceeds its entry limit",
        )));
    }
    Ok(rows
        .iter()
        .filter_map(|(id, descriptor)| {
            let id = native_model_id(id)?;
            if !descriptor.is_object()
                || descriptor.get("isDeprecated").and_then(Value::as_bool) == Some(true)
                || descriptor.get("available").and_then(Value::as_bool) == Some(false)
            {
                return None;
            }
            let label = descriptor
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|label| label.len() <= 256)
                .map(str::to_string);
            Some((id.to_string(), label))
        })
        .collect())
}

#[derive(Debug)]
pub(crate) enum OnboardResult {
    Pending { name: String },
    Complete(String),
}

pub(crate) async fn onboard_project(
    client: &reqwest::Client,
    origin: ProjectOrigin,
    bearer: &str,
    tier_id: &str,
    timeout: Duration,
) -> Result<OnboardResult, ControlFailure> {
    let value = control_json(
        client,
        Method::POST,
        origin.url(),
        ONBOARD_PROJECT_PATH,
        bearer,
        Some(&json!({ "tierId": tier_id, "metadata": { "ideType": "ANTIGRAVITY" } })),
        timeout,
    )
    .await?;
    onboard_result(&value, None)
}

pub(crate) async fn poll_project(
    client: &reqwest::Client,
    origin: ProjectOrigin,
    bearer: &str,
    name: &str,
    timeout: Duration,
) -> Result<OnboardResult, ControlFailure> {
    let name = operation_name(name).ok_or_else(invalid_onboard_response)?;
    let path = format!("/v1internal/{name}");
    let value = control_json(
        client,
        Method::GET,
        origin.url(),
        &path,
        bearer,
        None,
        timeout,
    )
    .await?;
    if value
        .get("name")
        .is_some_and(|reported| reported.as_str().and_then(operation_name) != Some(name))
    {
        return Err(invalid_onboard_response());
    }
    onboard_result(&value, Some(name))
}

fn onboard_result(
    value: &Value,
    polled_name: Option<&str>,
) -> Result<OnboardResult, ControlFailure> {
    match value.get("done") {
        Some(Value::Bool(true)) => agy_project::project_id(value.get("response").unwrap_or(value))
            .ok()
            .flatten()
            .map(|id| OnboardResult::Complete(id.into()))
            .ok_or_else(invalid_onboard_response),
        Some(Value::Bool(false)) | None => value
            .get("name")
            .and_then(Value::as_str)
            .and_then(operation_name)
            .or(polled_name)
            .map(|name| OnboardResult::Pending { name: name.into() })
            .ok_or_else(invalid_onboard_response),
        _ => Err(invalid_onboard_response()),
    }
}

fn operation_name(name: &str) -> Option<&str> {
    let name = name.strip_prefix('/').unwrap_or(name);
    let name = name.strip_prefix("v1internal/").unwrap_or(name);
    let id = name.strip_prefix("operations/")?;
    (!id.is_empty()
        && name.len() <= 512
        && id.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:~".contains(&byte))
        }))
    .then_some(name)
}

fn invalid_onboard_response() -> ControlFailure {
    ControlFailure::unavailable(ProxyError::bad_gateway(
        "Google returned an invalid Antigravity onboarding operation",
    ))
}

#[derive(Debug)]
pub(crate) struct ControlFailure {
    pub(crate) error: ProxyError,
    pub(crate) status: ProjectStatus,
    pub(crate) rejected: bool,
    pub(crate) terminal: bool,
    reason: Option<&'static str>,
    retry_lookup: bool,
}

impl ControlFailure {
    pub(crate) fn project_denial(status: ProjectStatus) -> Self {
        Self {
            status,
            rejected: true,
            ..Self::unavailable(project_error(status))
        }
    }

    pub(crate) fn allows_alternate_route(&self) -> bool {
        self.status == ProjectStatus::Unavailable
            && !matches!(
                self.error.status,
                StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
            )
            && matches!(self.reason, None | Some("ACCESS_TOKEN_SCOPE_INSUFFICIENT"))
    }

    pub(crate) fn allows_project_setup_check(&self) -> bool {
        self.status == ProjectStatus::Unavailable
            && self.reason.is_none()
            && matches!(
                self.error.status,
                StatusCode::FORBIDDEN
                    | StatusCode::BAD_REQUEST
                    | StatusCode::UNPROCESSABLE_ENTITY
                    | StatusCode::NOT_FOUND
            )
    }

    pub(crate) fn unavailable(error: ProxyError) -> Self {
        Self {
            error,
            status: ProjectStatus::Unavailable,
            rejected: false,
            terminal: false,
            reason: None,
            retry_lookup: false,
        }
    }

    fn with_response_context(mut self, operation: &str, http_status: Option<StatusCode>) -> Self {
        let status = self.error.status.as_u16();
        let mut detail = match http_status {
            Some(http) if http == self.error.status => format!("HTTP {status}"),
            Some(http) => format!("HTTP {}, mapped status {status}", http.as_u16()),
            None => format!("mapped status {status}"),
        };
        if let Some(reason) = self.reason {
            detail.push_str(&format!(", {reason}"));
        }
        self.error
            .message
            .push_str(&format!(" ({operation}, {detail})"));
        self
    }
}

async fn control_json(
    client: &reqwest::Client,
    method: Method,
    origin: &str,
    path: &str,
    bearer: &str,
    body: Option<&Value>,
    timeout: Duration,
) -> Result<Value, ControlFailure> {
    let request = client
        .request(method, join_url(origin, path))
        .bearer_auth(bearer)
        .header(
            reqwest::header::USER_AGENT,
            concat!("tokenswitch-client/", env!("CARGO_PKG_VERSION")),
        )
        .timeout(timeout);
    let request = if let Some(body) = body {
        request.json(body)
    } else {
        request
    };
    let mut response = request.send().await.map_err(|error| {
        let status = if error.is_timeout() {
            StatusCode::GATEWAY_TIMEOUT
        } else {
            StatusCode::BAD_GATEWAY
        };
        let mut failure = ControlFailure::unavailable(ProxyError {
            status,
            message: "Antigravity control request failed".into(),
        });
        failure.retry_lookup = true;
        failure
    })?;
    let status = response.status();
    let limit = if status.is_success() {
        MAX_CONTROL_RESPONSE
    } else {
        64 * 1024
    };
    let body = read_response_body_limited(&mut response, limit).await;
    if !status.is_success() {
        let value = body
            .ok()
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok());
        return Err(google_control_failure(origin, path, status, value.as_ref()));
    }
    let body = body.map_err(|_| {
        ControlFailure::unavailable(ProxyError::bad_gateway(
            "could not read Antigravity control response",
        ))
    })?;
    let value = decode_document(&body).map_err(ControlFailure::unavailable)?;
    if embedded_error(&value).is_some() {
        return Err(google_control_failure(origin, path, status, Some(&value)));
    }
    Ok(value)
}

fn google_control_failure(
    origin: &str,
    path: &str,
    status: StatusCode,
    document: Option<&Value>,
) -> ControlFailure {
    let action = match path {
        LOAD_PROJECT_PATH => "loadCodeAssist",
        MODELS_PATH => "fetchAvailableModels",
        ONBOARD_PROJECT_PATH => "onboardUser",
        aicode::LICENSES_PATH => "fetchLicenses",
        aicode::CONFIG_PATH => "fetchConfig",
        _ => "Project confirmation",
    };
    let host = [
        ProjectOrigin::Daily.url(),
        ProjectOrigin::Production.url(),
        aicode::ORIGIN,
    ]
    .into_iter()
    .find(|known| *known == origin)
    .and_then(|known| known.strip_prefix("https://"));
    let operation = host.map_or_else(|| action.to_string(), |host| format!("{host} {action}"));
    google_failure(status, document).with_response_context(&operation, Some(status))
}

fn upstream_error(status: StatusCode) -> ProxyError {
    ProxyError {
        status: if status.is_client_error() || status.is_server_error() {
            status
        } else {
            StatusCode::BAD_GATEWAY
        },
        message: "Google rejected the Antigravity request".into(),
    }
}

fn decode_document(body: &[u8]) -> Result<Value, ProxyError> {
    let value = serde_json::from_slice::<Value>(body)
        .map_err(|_| ProxyError::bad_gateway("invalid Antigravity response JSON"))?;
    if !value.is_object() {
        return Err(ProxyError::bad_gateway(
            "Antigravity response must be an object",
        ));
    }
    Ok(value)
}

fn embedded_error(value: &Value) -> Option<&Value> {
    value
        .get("error")
        .filter(|error| !error.is_null())
        .or_else(|| {
            value
                .pointer("/response/error")
                .filter(|error| !error.is_null())
        })
}

fn google_failure(http_status: StatusCode, document: Option<&Value>) -> ControlFailure {
    let rpc = document.and_then(embedded_error);
    let mapped = rpc.and_then(rpc_status);
    let reasons = || {
        rpc.into_iter()
            .flat_map(|rpc| {
                std::iter::once(rpc).chain(
                    rpc.get("details")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten(),
                )
            })
            .filter_map(|detail| detail.get("reason").and_then(Value::as_str))
    };
    let scope_denied = reasons().any(|reason| reason == "ACCESS_TOKEN_SCOPE_INSUFFICIENT");
    let protected_status = |status| {
        matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        )
    };
    let status = if scope_denied {
        StatusCode::FORBIDDEN
    } else if let Some(mapped) =
        mapped.filter(|status| protected_status(*status) && !protected_status(http_status))
    {
        mapped
    } else if http_status.is_client_error() {
        http_status
    } else {
        mapped.unwrap_or(http_status)
    };
    // Keep response diagnostics to recognized Google reasons. The RPC message and metadata
    // can contain account identifiers or links bound to a particular sign-in.
    let reason = reasons()
        .filter_map(|reason| {
            GOOGLE_ACCESS_REASONS
                .iter()
                .find(|(known, _)| *known == reason)
        })
        .max_by_key(|(_, status)| match status {
            Some(ProjectStatus::Ineligible) => 2,
            Some(ProjectStatus::ValidationRequired) => 1,
            _ => 0,
        });
    let classification = reason.and_then(|(_, status)| *status);
    let retry_lookup = reason.is_none()
        && !protected_status(status)
        && ((status.is_server_error()
            && (http_status.is_server_error()
                || mapped.is_some_and(|status| status.is_server_error())))
            || (matches!(
                http_status,
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ) && rpc.is_none()));
    let classification = classification.filter(|_| {
        !scope_denied
            && !matches!(
                status,
                StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
            )
    });
    let mut error = classification
        .map(project_error)
        .unwrap_or_else(|| upstream_error(status));
    if scope_denied {
        error.message =
            "Google reports that the Antigravity OAuth token lacks a required scope".into();
    }
    ControlFailure {
        status: classification.unwrap_or(ProjectStatus::Unavailable),
        rejected: (http_status.is_success() || http_status.is_client_error())
            && status.is_client_error()
            && !matches!(status, StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT),
        terminal: http_status.is_success()
            && (mapped.is_some() || classification.is_some())
            && document
                .and_then(|value| value.get("done"))
                .and_then(Value::as_bool)
                == Some(true),
        reason: reason.map(|(name, _)| *name),
        retry_lookup,
        error,
    }
}

const GOOGLE_ACCESS_REASONS: &[(&str, Option<ProjectStatus>)] = {
    use ProjectStatus::{Ineligible, ValidationRequired};
    &[
        ("VALIDATION_REQUIRED", Some(ValidationRequired)),
        ("AI_POLICY_REQUIRED", None),
        ("INELIGIBLE_ACCOUNT", Some(Ineligible)),
        ("ACCOUNT_NOT_ELIGIBLE_FOR_FREE_TIER", Some(Ineligible)),
        ("LOCATION_NOT_ELIGIBLE", Some(Ineligible)),
        ("UNSUPPORTED_LOCATION", Some(Ineligible)),
        ("RESTRICTED_AGE", Some(Ineligible)),
        ("RESTRICTED_NETWORK", Some(Ineligible)),
        ("LICENSE_REQUIRED", Some(Ineligible)),
        ("GEMINI_ENTERPRISE_LICENSE_REQUIRED", Some(Ineligible)),
        ("GEMINI_ENTERPRISE_LICENSE_NOT_VALID", Some(Ineligible)),
        ("ACCOUNT_SUSPENDED", Some(Ineligible)),
        ("ACCOUNT_DISABLED", Some(Ineligible)),
        ("USER_DISABLED", Some(Ineligible)),
        ("TOS_VIOLATION", Some(Ineligible)),
        ("ACCESS_TOKEN_SCOPE_INSUFFICIENT", None),
        ("ACCESS_TOKEN_EXPIRED", None),
        ("AUTH_FAILED", None),
        ("BILLING_DISABLED", None),
        ("CONSUMER_INVALID", None),
        ("SERVICE_DISABLED", None),
        ("SERVICE_SUSPENDED", None),
        ("UNSUPPORTED_CLIENT", None),
        ("USER_PROJECT_DENIED", None),
    ]
};

fn rpc_status(error: &Value) -> Option<StatusCode> {
    let code = error.get("code").and_then(Value::as_u64).unwrap_or(0);
    if (400..=599).contains(&code) {
        return StatusCode::from_u16(code as u16).ok();
    }
    let name = error
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(match (code, name) {
        (7, _) | (_, "PERMISSION_DENIED") => StatusCode::FORBIDDEN,
        (16, _) | (_, "UNAUTHENTICATED") => StatusCode::UNAUTHORIZED,
        (8, _) | (_, "RESOURCE_EXHAUSTED") => StatusCode::TOO_MANY_REQUESTS,
        (3 | 9 | 11, _) | (_, "INVALID_ARGUMENT" | "FAILED_PRECONDITION" | "OUT_OF_RANGE") => {
            StatusCode::BAD_REQUEST
        }
        (5, _) | (_, "NOT_FOUND") => StatusCode::NOT_FOUND,
        (6 | 10, _) | (_, "ALREADY_EXISTS" | "ABORTED") => StatusCode::CONFLICT,
        (4, _) | (_, "DEADLINE_EXCEEDED") => StatusCode::GATEWAY_TIMEOUT,
        (12, _) | (_, "UNIMPLEMENTED") => StatusCode::NOT_IMPLEMENTED,
        (13, _) | (_, "INTERNAL") => StatusCode::INTERNAL_SERVER_ERROR,
        (14, _) | (_, "UNAVAILABLE") => StatusCode::SERVICE_UNAVAILABLE,
        _ => return None,
    })
}

fn unwrap_response(mut value: Value) -> Result<Value, ProxyError> {
    let outer = value
        .as_object_mut()
        .ok_or_else(|| ProxyError::bad_gateway("Antigravity response must be an object"))?;
    if let Some(response) = outer.remove("response") {
        let Value::Object(mut response) = response else {
            return Err(ProxyError::bad_gateway(
                "invalid Antigravity response envelope",
            ));
        };
        for key in ["responseId", "modelVersion", "usageMetadata"] {
            if let Some(field) = outer.remove(key) {
                response.entry(key).or_insert(field);
            }
        }
        Ok(Value::Object(response))
    } else {
        Ok(value)
    }
}

fn response_document(body: &[u8]) -> Result<Value, ProxyError> {
    let value = decode_document(body)?;
    if embedded_error(&value).is_some() {
        return Err(google_failure(StatusCode::OK, Some(&value))
            .with_response_context("Gemini response", None)
            .error);
    }
    unwrap_response(value)
}

pub(super) fn normalize_response(body: &[u8], aicode: bool) -> Result<Bytes, ProxyError> {
    let mut document = response_document(body)?;
    if aicode {
        aicode::normalize_response(&mut document);
    }
    serde_json::to_vec(&document)
        .map(Bytes::from)
        .map_err(|_| ProxyError::bad_gateway("could not encode Antigravity response"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_project_reads_the_google_project_in_supported_formats() {
        for response in [
            json!({"cloudaicompanionProject": "authorized-project"}),
            json!({"cloudaicompanion_project": {"id": "projects/authorized-project"}}),
            json!({"projectId": "authorized-project", "project": "projects/authorized-project"}),
        ] {
            assert_eq!(
                agy_project::assess(&response).unwrap(),
                ProjectEligibility::Ready("authorized-project".into())
            );
        }
    }

    #[test]
    fn antigravity_project_requires_a_usable_grant() {
        for response in [
            json!({"cloudaicompanionProject": "projects/default-cli-project"}),
            json!({"project": "projects/other/path"}),
        ] {
            assert_eq!(
                agy_project::assess(&response).unwrap(),
                ProjectEligibility::Missing
            );
        }

        let validation = agy_project::assess(&json!({
            "cloudaicompanionProject": "authorized-project",
            "projectValidationError": {},
        }))
        .unwrap();
        assert_eq!(validation, ProjectEligibility::ValidationRequired);

        assert!(agy_project::assess(&json!({
            "cloudaicompanionProject": "authorized-project",
            "projectId": "second-project",
        }))
        .is_err());
    }

    #[test]
    fn antigravity_project_only_offers_the_eligible_default_tier() {
        let without_default =
            json!({"currentTier":{"id":"fixture-tier"}, "allowedTiers":[{"id":"fixture-tier"}]});
        assert_eq!(
            agy_project::assess(&without_default).unwrap(),
            ProjectEligibility::Missing
        );

        let mut eligible = json!({
            "allowed_tiers": [{"id":"fixture-tier","is_default":true}],
            "ineligible_tiers": [{"tier_id":"other-tier","reason_code":"VALIDATION_REQUIRED"}]
        });
        assert_eq!(
            agy_project::assess(&eligible).unwrap(),
            ProjectEligibility::EligibleForSetup("fixture-tier".into())
        );
        eligible["ineligible_tiers"][0]["tier_id"] = json!("FIXTURE-tier");
        assert_eq!(
            agy_project::assess(&eligible).unwrap(),
            ProjectEligibility::ValidationRequired
        );
        eligible["ineligible_tiers"]
            .as_array_mut()
            .unwrap()
            .push(json!({"reasonCode":"RESTRICTED_AGE"}));
        assert_eq!(
            agy_project::assess(&eligible).unwrap(),
            ProjectEligibility::Ineligible
        );

        let ambiguous = json!({
            "allowedTiers": [{"id":"fixture-tier","isDefault":true}],
            "allowed_tiers": [{"id":"other-tier","is_default":true}]
        });
        assert!(agy_project::assess(&ambiguous).is_err());
    }

    #[test]
    fn antigravity_rpc_denials_preserve_status_and_block_lookup_fallback() {
        for (rpc, expected) in [
            (json!({"code":7}), StatusCode::FORBIDDEN),
            (json!({"code":16}), StatusCode::UNAUTHORIZED),
            (
                json!({"status":"RESOURCE_EXHAUSTED"}),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (
                json!({"details":[{"reason":"ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}),
                StatusCode::FORBIDDEN,
            ),
        ] {
            for status in [
                StatusCode::OK,
                StatusCode::NOT_FOUND,
                StatusCode::SERVICE_UNAVAILABLE,
            ] {
                let failure = google_failure(status, Some(&json!({"response":{"error":rpc}})));
                assert_eq!(failure.error.status, expected);
                assert!(!failure.retry_lookup);
                assert_eq!(failure.rejected, status != StatusCode::SERVICE_UNAVAILABLE);
            }
        }
        assert!(google_failure(StatusCode::NOT_FOUND, None).retry_lookup);
        assert!(google_failure(StatusCode::SERVICE_UNAVAILABLE, None).retry_lookup);
        assert!(
            !google_failure(StatusCode::NOT_FOUND, Some(&json!({"error":{"code":5}}))).retry_lookup
        );
        let failure = google_failure(
            StatusCode::OK,
            Some(&json!({
                "done": true, "error": {"code":7, "details":[{"reason":"VALIDATION_REQUIRED"}]}
            })),
        );
        assert_eq!(failure.status, ProjectStatus::ValidationRequired);
        assert!(failure.terminal && failure.rejected);

        let failure = google_control_failure(
            ProjectOrigin::Daily.url(),
            MODELS_PATH,
            StatusCode::FORBIDDEN,
            Some(&json!({"error": {
                "status":"PERMISSION_DENIED", "message":"private account identifier",
                "details":[{"reason":"LOCATION_NOT_ELIGIBLE", "metadata":{"account":"private"}},
                           {"reason":"ARBITRARY_PRIVATE_VALUE"}]
            }})),
        );
        assert!(!failure.retry_lookup);
        assert_eq!(failure.status, ProjectStatus::Ineligible);
        assert!(failure.error.message.ends_with(
            "(daily-cloudcode-pa.googleapis.com fetchAvailableModels, HTTP 403, LOCATION_NOT_ELIGIBLE)"
        ));
        assert!(!failure.error.message.contains("private"));
        assert!(!failure.error.message.contains("ARBITRARY_PRIVATE_VALUE"));
    }

    #[test]
    fn antigravity_onboarding_only_polls_named_operations_on_its_origin() {
        for invalid in [
            "https://elsewhere.test/operations/x",
            "operations/../x",
            "operations/x?y",
            "operations/%2e%2e",
        ] {
            assert!(operation_name(invalid).is_none());
        }
        assert_eq!(
            operation_name("/v1internal/operations/new-42"),
            Some("operations/new-42")
        );
    }
}
