use std::collections::{BTreeMap, BTreeSet};

use super::*;

pub(crate) const ORIGIN: &str = "https://aicode.googleapis.com";
pub(super) const LICENSES_PATH: &str = "/v1alpha:fetchLicenses";
pub(crate) const CONFIG_PATH: &str = "/v1alpha:fetchConfig";

pub(crate) struct Grant {
    bearer: String,
    tier: String,
    models: BTreeMap<String, Model>,
}

#[derive(Default)]
struct Model {
    display_name: Option<String>,
    experience: Option<String>,
}

impl Grant {
    pub(crate) fn bearer(&self) -> &str {
        &self.bearer
    }

    pub(crate) fn models(&self) -> AntigravityModels {
        self.models
            .iter()
            .map(|(id, model)| (id.clone(), model.display_name.clone()))
            .collect()
    }

    pub(in crate::proxy) fn prepare_generation(
        &self,
        request: &mut AdapterRequest,
    ) -> Result<String, ProxyError> {
        let model = request_model(request)?;
        let advertised = self.models.get(model).ok_or_else(|| {
            ProxyError::bad_request("Model is unavailable for this Antigravity AICode account")
        })?;
        let path = match request.gemini_action {
            Some(GeminiRouteAction::GenerateContent) => "/v1alpha:generateContent",
            Some(GeminiRouteAction::StreamGenerateContent) => {
                "/v1alpha:streamGenerateContent?alt=sse"
            }
            _ => {
                return Err(ProxyError::bad_request(
                    "unsupported Antigravity AICode operation",
                ))
            }
        };
        let Value::Object(mut body) = serde_json::from_slice::<Value>(&request.body)
            .map_err(|_| ProxyError::bad_request("Antigravity request must be a JSON object"))?
        else {
            return Err(ProxyError::bad_request(
                "Antigravity request must be a JSON object",
            ));
        };
        for (camel, snake) in [
            ("systemInstruction", "system_instruction"),
            ("generationConfig", "generation_config"),
            ("toolConfig", "tool_config"),
            ("safetySettings", "safety_settings"),
            ("cachedContent", "cached_content"),
        ] {
            normalize_alias(&mut body, camel, snake);
        }
        if aicode_unsupported_options(&body) {
            return Err(ProxyError::bad_request(
                "This request uses generation options unavailable on Antigravity AICode",
            ));
        }
        body.retain(|key, _| {
            matches!(
                key.as_str(),
                "contents"
                    | "systemInstruction"
                    | "tools"
                    | "toolConfig"
                    | "generationConfig"
                    | "safetySettings"
                    | "cachedContent"
            )
        });
        if let Some(experience) = advertised.experience.as_deref() {
            body.insert("aicode".into(), json!({"experience": experience}));
        } else {
            body.insert("model".into(), json!(model));
        }
        body.insert("entitlement".into(), json!({"userTier": self.tier}));
        request.body =
            Bytes::from(serde_json::to_vec(&body).map_err(|_| {
                ProxyError::bad_request("could not encode Antigravity AICode request")
            })?);
        Ok(join_url(ORIGIN, path))
    }
}

pub(in crate::proxy) fn is_generation(url: &str) -> bool {
    url.strip_prefix(ORIGIN)
        .is_some_and(|path| path.starts_with("/v1alpha:"))
}

pub(crate) enum Discovery<T> {
    Granted(T),
    Unavailable(UnavailableGrant),
}

pub(crate) enum UnavailableGrant {
    AccountScopeMissing,
    ScopedExchangeRejected,
    ScopedTokenMissing,
    LicenseEndpointUnavailable,
    NoPaidLicense,
    UnrecognizedLicense,
    CatalogEndpointUnavailable,
    EmptyCatalog,
}

impl UnavailableGrant {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::AccountScopeMissing => "The account authorization lacks the AICode scope.",
            Self::ScopedExchangeRejected => {
                "The scoped AICode token exchange is unavailable for this authorization."
            }
            Self::ScopedTokenMissing => {
                "Google returned no token with the requested single AICode scope."
            }
            Self::LicenseEndpointUnavailable => {
                "The AICode license endpoint is unavailable for this authorization."
            }
            Self::NoPaidLicense => "Google returned no paid AICode license for this account.",
            Self::UnrecognizedLicense => {
                "Client could not read a usable tier from the AICode license response."
            }
            Self::CatalogEndpointUnavailable => {
                "The AICode catalog endpoint is unavailable for this authorization."
            }
            Self::EmptyCatalog => "Client found no supported models in Google's AICode catalog.",
        }
    }
}

pub(crate) async fn discover(
    client: &reqwest::Client,
    bearer: String,
    timeout: Duration,
) -> Result<Discovery<Grant>, ControlFailure> {
    let started = Instant::now();
    let Some(licenses) = get(client, &bearer, LICENSES_PATH, timeout / 2).await? else {
        return Ok(Discovery::Unavailable(
            UnavailableGrant::LicenseEndpointUnavailable,
        ));
    };
    let licenses = licenses
        .get("licenses")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid_config("invalid Antigravity AICode license response"))?;
    let mut unrecognized = false;
    let mut tiers = licenses.iter().filter_map(|entry| {
        let tier = entry
            .get("userTier")
            .or_else(|| entry.get("user_tier"))
            .and_then(Value::as_str)
            .filter(|tier| {
                !tier.is_empty()
                    && tier.len() <= 64
                    && tier
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            });
        unrecognized |= tier.is_none();
        tier.filter(|tier| !tier.eq_ignore_ascii_case("free-tier"))
    });
    let Some(tier) = tiers.next() else {
        return Ok(Discovery::Unavailable(if unrecognized {
            UnavailableGrant::UnrecognizedLicense
        } else {
            UnavailableGrant::NoPaidLicense
        }));
    };
    if tiers.any(|other| tier != other) {
        return Err(invalid_config(
            "Google returned conflicting Antigravity AICode licenses",
        ));
    }
    let remaining = timeout.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return Err(invalid_config("Antigravity AICode discovery timed out"));
    }
    let Some(config) = get(client, &bearer, CONFIG_PATH, remaining).await? else {
        return Ok(Discovery::Unavailable(
            UnavailableGrant::CatalogEndpointUnavailable,
        ));
    };
    let models = model_catalog(&config)?;
    if models.is_empty() {
        return Ok(Discovery::Unavailable(UnavailableGrant::EmptyCatalog));
    }
    Ok(Discovery::Granted(Grant {
        bearer,
        tier: tier.to_owned(),
        models,
    }))
}

async fn get(
    client: &reqwest::Client,
    bearer: &str,
    path: &str,
    timeout: Duration,
) -> Result<Option<Value>, ControlFailure> {
    match control_json(client, Method::GET, ORIGIN, path, bearer, None, timeout).await {
        Ok(document) => unwrap_response(document)
            .map(Some)
            .map_err(ControlFailure::unavailable),
        Err(error)
            if error.status == ProjectStatus::Unavailable
                && error.retry_lookup
                && matches!(
                    error.error.status,
                    StatusCode::NOT_FOUND
                        | StatusCode::METHOD_NOT_ALLOWED
                        | StatusCode::NOT_IMPLEMENTED
                ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn model_catalog(config: &Value) -> Result<BTreeMap<String, Model>, ControlFailure> {
    let mut models = BTreeMap::<String, Model>::new();
    let mut excluded = BTreeSet::new();
    for (camel, snake, experiences) in [
        ("availableModels", "available_models", false),
        ("availableExperiences", "available_experiences", true),
    ] {
        let Some(rows) = config
            .get(camel)
            .or_else(|| config.get(snake))
            .filter(|value| !value.is_null())
        else {
            continue;
        };
        let rows = rows
            .as_array()
            .ok_or_else(|| invalid_config("invalid Antigravity AICode model catalog"))?;
        for entry in rows {
            let model = if experiences {
                entry.get("model").unwrap_or(&Value::Null)
            } else {
                entry
            };
            let Some(id) = model
                .get("modelId")
                .or_else(|| model.get("model_id"))
                .and_then(Value::as_str)
                .and_then(native_model_id)
            else {
                continue;
            };
            if [
                entry,
                model,
                entry
                    .get("surfaceConfig")
                    .or_else(|| entry.get("surface_config"))
                    .unwrap_or(&Value::Null),
            ]
            .iter()
            .any(|value| {
                ["disabled", "unavailable"]
                    .iter()
                    .any(|field| value.get(field).and_then(Value::as_bool) == Some(true))
            }) {
                excluded.insert(id.to_owned());
                continue;
            }
            let experience = if experiences {
                let Some(name) = entry.get("name").and_then(Value::as_str).filter(|name| {
                    !name.is_empty() && name.len() <= 256 && !name.chars().any(|c| c.is_control())
                }) else {
                    continue;
                };
                Some(name.to_owned())
            } else {
                None
            };
            let model_entry = models.entry(id.to_owned()).or_default();
            if model_entry.display_name.is_none() {
                model_entry.display_name = model
                    .get("displayName")
                    .or_else(|| model.get("display_name"))
                    .and_then(Value::as_str)
                    .filter(|label| label.len() <= 256)
                    .map(str::to_owned);
            }
            if model_entry.experience.is_none() {
                model_entry.experience = experience;
            }
        }
    }
    models.retain(|id, _| !excluded.contains(id));
    if models.len() > MAX_MODELS {
        return Err(invalid_config(
            "Antigravity AICode model catalog exceeds its entry limit",
        ));
    }
    Ok(models)
}

fn invalid_config(message: &'static str) -> ControlFailure {
    ControlFailure::unavailable(ProxyError::bad_gateway(message))
}

fn aicode_unsupported_options(body: &serde_json::Map<String, Value>) -> bool {
    let any_unsupported_mode = body
        .get("toolConfig")
        .and_then(|config| {
            config
                .get("functionCallingConfig")
                .or_else(|| config.get("function_calling_config"))
        })
        .and_then(|config| config.get("mode"))
        .is_some_and(|mode| {
            mode.as_i64() == Some(4)
                || mode
                    .as_str()
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("validated") || mode == "4")
        });
    let unsupported_thinking = body
        .get("generationConfig")
        .and_then(|config| {
            config
                .get("thinkingConfig")
                .or_else(|| config.get("thinking_config"))
        })
        .and_then(|config| {
            config
                .get("thinkingLevel")
                .or_else(|| config.get("thinking_level"))
        })
        .is_some_and(|level| {
            level.as_i64().is_some_and(|level| level >= 5)
                || level.as_str().is_some_and(|level| {
                    matches!(
                        level.to_ascii_uppercase().as_str(),
                        "5" | "6" | "7" | "XHIGH" | "EXTRA_HIGH" | "MAX"
                    )
                })
        });
    any_unsupported_mode
        || unsupported_thinking
        || body.contains_key("continuationToken")
        || body.contains_key("continuation_token")
}

fn normalize_alias(object: &mut serde_json::Map<String, Value>, camel: &str, snake: &str) {
    if let Some(value) = object.remove(snake) {
        object.entry(camel).or_insert(value);
    }
}

pub(super) fn normalize_response(document: &mut Value) {
    let Some(object) = document.as_object_mut() else {
        return;
    };
    for (camel, snake) in [
        ("promptFeedback", "prompt_feedback"),
        ("modelVersion", "model_version"),
        ("responseId", "response_id"),
        ("usageMetadata", "usage_metadata"),
    ] {
        normalize_alias(object, camel, snake);
    }
    const FINISH: [&str; 16] = [
        "FINISH_REASON_UNSPECIFIED",
        "STOP",
        "MAX_TOKENS",
        "SAFETY",
        "RECITATION",
        "OTHER",
        "BLOCKLIST",
        "PROHIBITED_CONTENT",
        "SPII",
        "MALFORMED_FUNCTION_CALL",
        "IMAGE_SAFETY",
        "IMAGE_PROHIBITED_CONTENT",
        "IMAGE_RECITATION",
        "IMAGE_OTHER",
        "UNEXPECTED_TOOL_CALL",
        "NO_IMAGE",
    ];
    if let Some(candidates) = object.get_mut("candidates").and_then(Value::as_array_mut) {
        for candidate in candidates.iter_mut().filter_map(Value::as_object_mut) {
            normalize_alias(candidate, "finishReason", "finish_reason");
            if let Some(reason) = candidate.get_mut("finishReason") {
                normalize_enum(reason, &FINISH);
            }
        }
    }
    if let Some(feedback) = object
        .get_mut("promptFeedback")
        .and_then(Value::as_object_mut)
    {
        normalize_alias(feedback, "blockReason", "block_reason");
        if let Some(reason) = feedback.get_mut("blockReason") {
            normalize_enum(
                reason,
                &[
                    "BLOCKED_REASON_UNSPECIFIED",
                    "SAFETY",
                    "OTHER",
                    "BLOCKLIST",
                    "PROHIBITED_CONTENT",
                    "IMAGE_SAFETY",
                ],
            );
        }
    }
}

fn normalize_enum(value: &mut Value, names: &[&str]) {
    if let Some(code) = value.as_u64().or_else(|| value.as_str()?.parse().ok()) {
        *value = json!(names.get(code as usize).copied().unwrap_or(names[0]));
    }
}
