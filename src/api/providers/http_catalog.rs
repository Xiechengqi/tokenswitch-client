use super::{
    gemini_catalog, read_provider_control_response_body, ApiError, CatalogAudience,
    FetchedProviderModel, ProviderModelsFetchResult, ProviderOperationOutcome,
    PROVIDER_MODELS_RESPONSE_BODY_LIMIT_BYTES,
};
use reqwest::{header::HeaderMap, Client, StatusCode};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

#[derive(Clone, Copy, PartialEq)]
pub(in crate::api) enum CatalogWire {
    Bedrock,
    Gemini,
    Messages,
    ClaudeOAuth,
    OpenAi,
    Compatible,
}

impl CatalogWire {
    fn cursor(self) -> &'static str {
        match self {
            Self::Gemini => "pageToken",
            Self::Messages | Self::ClaudeOAuth => "after_id",
            Self::OpenAi | Self::Compatible | Self::Bedrock => "after",
        }
    }

    fn page(
        self,
        mut raw: Value,
    ) -> Result<(Vec<FetchedProviderModel>, Option<String>), &'static str> {
        use crate::domain::providers::model_catalog::{
            validate_catalog_envelope, UNVERIFIED_CONTINUATION,
        };
        let cursors: &[&str] = match self {
            Self::Gemini => &["nextPageToken"],
            Self::Bedrock => &[],
            _ => &["has_more"],
        };
        validate_catalog_envelope(&raw, cursors).map_err(|err| {
            if err == UNVERIFIED_CONTINUATION {
                "unsupported continuation in model catalog"
            } else {
                "upstream returned an error object"
            }
        })?;
        if self == Self::Gemini {
            return gemini_catalog::parse_page(raw);
        }
        if self == Self::Bedrock {
            let mut models = Vec::new();
            let mut seen = BTreeSet::new();
            for row in raw
                .get_mut("modelSummaries")
                .and_then(Value::as_array_mut)
                .ok_or("missing Bedrock model summaries")?
            {
                let id = row["modelId"]
                    .as_str()
                    .filter(|id| crate::domain::providers::model_catalog::valid_id(id))
                    .ok_or("invalid Bedrock model ID")?
                    .to_owned();
                if !seen.insert(id.clone()) {
                    return Err("duplicate Bedrock model");
                }
                if row["modelLifecycle"]["status"] != "ACTIVE"
                    || !crate::domain::providers::model_catalog::enabled(row)
                    || !["inputModalities", "outputModalities"].iter().all(|k| {
                        row[*k]
                            .as_array()
                            .is_some_and(|values| values.iter().any(|v| v == "TEXT"))
                    })
                {
                    continue;
                }
                models.push(FetchedProviderModel {
                    upstream_model: id.clone(),
                    id,
                    display_name: row["modelName"].as_str().map(str::to_owned),
                    raw: row.take(),
                });
            }
            return Ok((models, None));
        }
        let next = match raw.get("has_more") {
            None if self != Self::ClaudeOAuth => None,
            Some(Value::Bool(false)) => None,
            Some(Value::Bool(true)) => Some(
                raw["last_id"]
                    .as_str()
                    .filter(|v| !v.trim().is_empty())
                    .ok_or("missing model catalog cursor")?
                    .to_owned(),
            ),
            _ => return Err("invalid has_more"),
        };
        let legacy = self == Self::Compatible && raw.get("data").is_none();
        let rows = raw
            .get_mut(if legacy { "models" } else { "data" })
            .and_then(Value::as_array_mut)
            .ok_or("missing model array")?;
        let mut models = Vec::with_capacity(rows.len());
        for row in rows {
            let key = row.get("id").or_else(|| {
                if self == Self::Compatible {
                    row.get("name")
                } else {
                    None
                }
            });
            let name = key
                .and_then(Value::as_str)
                .filter(|name| self != Self::ClaudeOAuth || name.trim() == *name)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("missing model id")?;
            let id = if legacy {
                name.strip_prefix("models/").unwrap_or(name)
            } else {
                name
            };
            if !crate::domain::providers::model_catalog::valid_id(id) {
                return Err("empty model id");
            }
            models.push(FetchedProviderModel {
                id: id.to_owned(),
                upstream_model: name.to_owned(),
                display_name: row
                    .get("displayName")
                    .or_else(|| row.get("display_name"))
                    .or_else(|| row.get("name").filter(|_| row.get("id").is_some()))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                raw: row.take(),
            });
        }
        Ok((models, next))
    }
}

pub(in crate::api) const NO_MODELS_ENDPOINT: &str = "no_models_endpoint";

pub(in crate::api) async fn fetch(
    client: &Client,
    url: String,
    headers: HeaderMap,
    timeout: Duration,
    wire: CatalogWire,
    audience: CatalogAudience,
) -> Result<ProviderModelsFetchResult, ApiError> {
    let read = read_pages_inner(
        client,
        &url,
        &headers,
        wire,
        audience == CatalogAudience::Draft,
    );
    let models = tokio::time::timeout(timeout, read)
        .await
        .map_err(|_| {
            ApiError::bad_gateway("incomplete model catalog: discovery deadline exceeded")
        })?
        .map_err(|error| {
            let mut api = ApiError::bad_gateway(error.message);
            // The admin client uses HTTP 401 to invalidate its own login session.
            if audience == CatalogAudience::Management {
                return api;
            }
            if let Some(failure) = error
                .invalid_response
                .filter(|_| audience == CatalogAudience::Draft)
            {
                api.code = Some(failure.code());
                return api;
            }
            match error.status {
                Some(
                    StatusCode::NOT_FOUND
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::NOT_IMPLEMENTED,
                ) if !error.incomplete => {
                    api.code = Some(NO_MODELS_ENDPOINT);
                }
                Some(status @ (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)) => {
                    api.status = status;
                }
                Some(StatusCode::TOO_MANY_REQUESTS) => {
                    api.status = StatusCode::TOO_MANY_REQUESTS;
                    api = api
                        .with_retryable(true)
                        .with_retry_after_ms(error.retry_after_ms);
                }
                _ => {}
            }
            api
        })?;
    Ok(ProviderModelsFetchResult {
        url,
        models,
        source: Some("upstream".into()),
        stale: Some(false),
        fetched_at_ms: Some(chrono::Utc::now().timestamp_millis()),
    })
}

const UPSTREAM_STATUS: &str = "upstream returned HTTP ";

pub(super) struct CatalogFailure {
    pub(super) outcome: ProviderOperationOutcome,
    /// The status the upstream actually returned, if it answered at all.
    pub(super) status: Option<u16>,
}

/// Explains a failed directory read for `CatalogAudience::Provider`.
pub(super) fn classify(error: &ApiError) -> CatalogFailure {
    use ProviderOperationOutcome as Outcome;
    let status = error
        .message
        .split_once(UPSTREAM_STATUS)
        .or_else(|| error.message.split_once("directory returned HTTP "))
        .and_then(|(_, rest)| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok());
    let outcome = match status {
        Some(401 | 403) => Outcome::Auth,
        Some(402) => Outcome::Quota,
        Some(404 | 405 | 501) => Outcome::Unsupported,
        Some(408 | 504) => Outcome::Timeout,
        Some(429) => Outcome::RateLimit,
        Some(400..=499) => Outcome::Protocol,
        Some(_) => Outcome::Upstream,
        None if error.status == StatusCode::NOT_IMPLEMENTED => Outcome::Unsupported,
        None if error.status.is_client_error() => Outcome::InvalidConfig,
        None if error.message.contains("deadline exceeded") => Outcome::Timeout,
        None if error.message.contains("error sending request")
            || error.message.contains("directory unavailable") =>
        {
            Outcome::Network
        }
        None => Outcome::Protocol,
    };
    CatalogFailure { outcome, status }
}

pub(super) struct CatalogReadError {
    pub(super) status: Option<StatusCode>,
    invalid_response: Option<crate::proxy::adapters::ResponseFailure>,
    pub(super) incomplete: bool,
    retry_after_ms: Option<i64>,
    message: String,
}

pub(super) async fn read_pages(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    wire: CatalogWire,
) -> Result<Vec<FetchedProviderModel>, CatalogReadError> {
    read_pages_inner(client, url, headers, wire, false).await
}

async fn read_pages_inner(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    wire: CatalogWire,
    draft: bool,
) -> Result<Vec<FetchedProviderModel>, CatalogReadError> {
    let mut models = Vec::<FetchedProviderModel>::new();
    let mut indices = BTreeMap::<String, usize>::new();
    let mut seen = BTreeSet::new();
    let mut next = None::<String>;
    let mut remaining = if wire == CatalogWire::ClaudeOAuth {
        2 * 1024 * 1024
    } else {
        PROVIDER_MODELS_RESPONSE_BODY_LIMIT_BYTES
    };
    for page in 1..=16 {
        let incomplete = |why: &str| CatalogReadError {
            status: None,
            invalid_response: None,
            incomplete: true,
            retry_after_ms: None,
            message: format!("incomplete model catalog on page {page}: {why}"),
        };
        let mut request = client.get(url).headers(headers.clone());
        if wire == CatalogWire::ClaudeOAuth {
            request = request.query(&[("limit", "100")]);
        }
        if let Some(cursor) = next.take() {
            request = request.query(&[(wire.cursor(), cursor)]);
        }
        let mut response = request.send().await.map_err(|error| CatalogReadError {
            incomplete: page > 1,
            ..incomplete(&error.without_url().to_string())
        })?;
        if !response.status().is_success() {
            let status = response.status();
            let invalid_response = if draft && matches!(status.as_u16(), 404 | 405) {
                read_provider_control_response_body(&mut response, remaining)
                    .await
                    .ok()
                    .and_then(|body| {
                        crate::proxy::adapters::ResponseFailure::path(status.as_u16(), &body)
                    })
            } else {
                None
            };
            return Err(CatalogReadError {
                invalid_response,
                status: Some(status),
                incomplete: page > 1,
                retry_after_ms: crate::proxy::retry_after_ms_from_headers(response.headers())
                    .and_then(|delay| i64::try_from(delay).ok()),
                ..incomplete(&format!("{UPSTREAM_STATUS}{status}"))
            });
        }
        let body = read_provider_control_response_body(&mut response, remaining)
            .await
            .map_err(|_| incomplete("page read failed or cumulative byte limit exceeded"))?;
        remaining -= body.len();
        let invalid = |why: &str, failure| CatalogReadError {
            invalid_response: Some(failure),
            ..incomplete(why)
        };
        let raw = serde_json::from_slice(&body)
            .map_err(|_| invalid("invalid models page", Default::default()))?;
        let failure = if draft {
            crate::proxy::adapters::ResponseFailure::declared_failure(&raw, None)
        } else {
            None
        };
        let (rows, cursor) = wire
            .page(raw)
            .map_err(|why| invalid(why, failure.unwrap_or_default()))?;
        for row in rows {
            if let Some(&index) = indices.get(&row.id) {
                let old = &models[index].raw;
                if wire == CatalogWire::Gemini {
                    if gemini_catalog::declared_methods(old)
                        != gemini_catalog::declared_methods(&row.raw)
                    {
                        return Err(incomplete("duplicate model has conflicting methods"));
                    }
                    // A later disabled row revokes the entire ID, including a
                    // previously parsed page. Never let a later grant undo it.
                    if !crate::domain::providers::model_catalog::enabled(&row.raw) {
                        models[index] = row;
                    } else if crate::domain::providers::model_catalog::enabled(old) {
                        for key in ["inputTokenLimit", "outputTokenLimit"] {
                            if let Some(limit) = row.raw[key].as_u64() {
                                let target = &mut models[index].raw[key];
                                *target = Value::from(
                                    target
                                        .as_u64()
                                        .map_or(limit, |previous| previous.min(limit)),
                                );
                            }
                        }
                    }
                } else if old != &row.raw {
                    return Err(incomplete("duplicate model has conflicting descriptors"));
                }
            } else {
                indices.insert(row.id.clone(), models.len());
                models.push(row);
            }
        }
        let Some(cursor) = cursor else {
            models.retain(|row| crate::domain::providers::model_catalog::enabled(&row.raw));
            if wire == CatalogWire::Gemini {
                models.sort_by(|a, b| a.id.cmp(&b.id));
            }
            return Ok(models);
        };
        if cursor.trim().is_empty() || !seen.insert(cursor.clone()) {
            return Err(incomplete("empty or repeated continuation cursor"));
        }
        next = Some(cursor);
    }
    Err(CatalogReadError {
        status: None,
        invalid_response: None,
        incomplete: true,
        retry_after_ms: None,
        message: "incomplete model catalog: page limit exceeded".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Query, http::StatusCode, routing::get, Json, Router};
    use serde_json::json;

    #[test]
    fn every_http_catalog_rejects_nested_and_unverified_continuations() {
        for wire in [
            CatalogWire::Gemini,
            CatalogWire::Messages,
            CatalogWire::ClaudeOAuth,
            CatalogWire::OpenAi,
            CatalogWire::Compatible,
        ] {
            let valid = if wire == CatalogWire::Gemini {
                json!({"models":[{"name":"models/m"}]})
            } else {
                json!({"data":[{"id":"m"}],"has_more":false})
            };
            assert_eq!(wire.page(valid.clone()).unwrap().0.len(), 1);
            for partial in [
                json!({"pagination":{"nextCursor":"p"}}),
                json!({"links":{"next":"p"}}),
                json!({"errors":[{"code":"expired"}]}),
                json!({"nextPage":2}),
                json!({"pagination":{"has_more":true}}),
            ] {
                let mut raw = valid.clone();
                raw.as_object_mut()
                    .unwrap()
                    .extend(partial.as_object().unwrap().clone());
                assert!(wire.page(raw).is_err());
            }
        }
    }

    #[test]
    fn bedrock_catalog_requires_active_text_models_and_complete_results() {
        let row = json!({"modelId":"new.model:0","modelName":"New","inputModalities":["TEXT"],"outputModalities":["TEXT"],"modelLifecycle":{"status":"ACTIVE"},"responseStreamingSupported":false});
        let mut image = row.clone();
        image["modelId"] = json!("images");
        image["outputModalities"] = json!(["IMAGE"]);
        let mut legacy = row.clone();
        legacy["modelId"] = json!("old");
        legacy["modelLifecycle"]["status"] = json!("LEGACY");
        let (rows, next) = CatalogWire::Bedrock
            .page(json!({"modelSummaries":[row,image,legacy]}))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "new.model:0");
        assert_eq!(rows[0].raw["responseStreamingSupported"], false);
        assert!(next.is_none());
        for raw in [
            json!({"modelSummaries":[row,row]}),
            json!({"modelSummaries":[],"nextToken":"partial"}),
            json!({}),
        ] {
            assert!(CatalogWire::Bedrock.page(raw).is_err());
        }
    }

    #[tokio::test]
    async fn compatible_catalog_reads_to_completion_with_the_protocol_cursor() {
        for wire in [CatalogWire::Messages, CatalogWire::OpenAi] {
            for mode in [
                "complete",
                "bad-second",
                "conflicting-row",
                "repeat",
                "no-cursor",
                "mixed",
                "error",
                "empty",
                "missing",
                "unknown-next",
            ] {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!("http://{}/models", listener.local_addr().unwrap());
                let handler = move |Query(query): Query<BTreeMap<String, String>>,
                                    headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer fixture");
                    let first = json!({"data": [{"id":"one"}, {"id":"one"}], "has_more":true, "last_id":"opaque +/"});
                    let page = match mode {
                        "bad-second" if !query.is_empty() => {
                            return (StatusCode::BAD_GATEWAY, Json(json!({})))
                        }
                        "conflicting-row" if !query.is_empty() => {
                            json!({"data":[{"id":"one","display_name":"another"}]})
                        }
                        "repeat" => first,
                        "missing" => json!({}),
                        "error" => json!({"data":[],"error":{"type":"error"}}),
                        "mixed" => json!({"data":[{"id":"one"},{}]}),
                        "no-cursor" => json!({"data":[],"has_more":true}),
                        "unknown-next" => json!({"data":[],"next_cursor":"opaque"}),
                        "empty" => json!({"data":[]}),
                        _ if query.is_empty() => first,
                        _ => {
                            assert_eq!(
                                query.get(wire.cursor()).map(String::as_str),
                                Some("opaque +/")
                            );
                            json!({"data":[{"id":"two"}],"has_more":false})
                        }
                    };
                    (StatusCode::OK, Json(page))
                };
                let route = Router::new().route("/models", get(handler));
                let server =
                    tokio::spawn(async move { axum::serve(listener, route).await.unwrap() });
                let mut headers = HeaderMap::new();
                headers.insert("authorization", "Bearer fixture".parse().unwrap());
                let result = fetch(
                    &Client::new(),
                    url,
                    headers,
                    Duration::from_secs(3),
                    wire,
                    CatalogAudience::Provider,
                )
                .await;
                match mode {
                    "complete" => assert_eq!(
                        result
                            .unwrap()
                            .models
                            .iter()
                            .map(|m| m.id.as_str())
                            .collect::<Vec<_>>(),
                        ["one", "two"]
                    ),
                    "empty" => assert!(result.unwrap().models.is_empty()),
                    _ => assert!(result.is_err(), "{mode}"),
                }
                server.abort();
            }
        }
    }
}
