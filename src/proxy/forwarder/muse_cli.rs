use super::*;
use axum::response::IntoResponse;

/// Each CLI helper uses the same signed Codex Share and managed-account generation as Responses.
pub(crate) async fn forward(
    state: ServerState,
    headers: HeaderMap,
    uri: http::Uri,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let path = uri.path();
    let action = path
        .strip_prefix("/muse-code/")
        .or_else(|| path.strip_prefix("/v1/muse-code/"))
        .ok_or_else(|| ProxyError::not_found("Unknown Muse endpoint"))?;
    let mut ctx = request_context_from_headers(&headers);
    ctx.quota_app = Some(AppKind::Codex);
    ctx.started_at_ms = Some(crate::infra::time::now_ms());
    let share = ctx
        .share_id
        .as_deref()
        .ok_or_else(|| ProxyError::unauthorized("Muse CLI requires a Share"))?;
    let (share_name, _lease) = validate_and_acquire_share_invocation_value_operation(
        &state,
        share,
        AppKind::Codex,
        ctx.user_email.as_deref(),
    )
    .await?;
    ctx.share_name = Some(share_name);
    let execution = select_codex_share_execution(&state, share).await?;
    if !execution.driver_is("oauth.muse_responses") {
        return Err(ProxyError::bad_request(
            "This Share requires a Muse Code account",
        ));
    }
    if action != "models" {
        refresh_execution_managed_account_if_needed(&state, &execution).await?;
    }
    let accounts =
        revalidate_execution_before_account_lease(&state, &execution, Some(share), AppKind::Codex)
            .await?;
    let (scope, mut account) = super::super::muse::MuseScope::capture(&execution, &accounts, &ctx)?;
    let _guard = acquire_account_in_flight(
        &state,
        &execution.stored,
        &accounts,
        &state.account_in_flight.snapshot(),
    )?;
    let now = current_time_ms() as i64;
    let visible = crate::domain::muse::CODE_MODELS
        .iter()
        .filter(|m| {
            let allowed = match &execution.plan.model_policy {
                crate::domain::providers::runtime::RuntimeModelPolicy::Single {
                    upstream_model,
                } => upstream_model == m.id,
                policy => ProxyError::check_requested_model(policy, Some(m.id)).is_ok(),
            };
            allowed && crate::domain::muse::available(&account, m.id, now)
        })
        .collect::<Vec<_>>();
    if action == "models" {
        let rows = visible.iter().map(|m|json!({"id":m.id,"object":"model","owned_by":"meta","metadata":{"muse-code":m.metadata()}})).collect::<Vec<_>>();
        return Ok(axum::Json(json!({"object":"list","data":rows})).into_response());
    }
    let model = visible
        .first()
        .ok_or_else(|| ProxyError {
            status: StatusCode::FORBIDDEN,
            message: "No permitted Muse model".into(),
        })?
        .id;
    if body.len() > 64 * 1024 {
        return Err(ProxyError::bad_request(
            "Muse utility request exceeds 64 KiB",
        ));
    }
    let origin = "https://api.meta.ai/";
    #[cfg(test)]
    let origin = execution.stored.provider.settings_config["testMuseUtilitiesUrl"]
        .as_str()
        .unwrap_or(origin);
    let mut url = url::Url::parse(origin).expect("fixed Muse utility origin");
    url.set_path(&format!("muse-code/{action}"));
    let payload = match action {
        "config" => {
            if let Some(channel) = uri.query().and_then(|q| {
                url::form_urlencoded::parse(q.as_bytes())
                    .find(|(k, _)| k == "channel")
                    .map(|(_, v)| v.into_owned())
            }) {
                if channel.len() > 64 {
                    return Err(ProxyError::bad_request("Invalid Muse config channel"));
                }
                url.query_pairs_mut().append_pair("channel", &channel);
            }
            None
        }
        "search" | "browser_open" => {
            let doc: Value = serde_json::from_slice(&body)
                .map_err(|_| ProxyError::bad_request("Invalid Muse utility request"))?;
            if action == "search" {
                let query = doc["query"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| ProxyError::bad_request("Muse search requires a query"))?;
                Some(json!({"query":query}))
            } else {
                let target = doc["url"]
                    .as_str()
                    .and_then(|s| url::Url::parse(s).ok())
                    .filter(|u| {
                        u.scheme() == "https"
                            && u.username().is_empty()
                            && u.password().is_none()
                            && u.port().is_none()
                            && u.domain().is_some_and(|d| {
                                d.contains('.')
                                    && !d.ends_with(".localhost")
                                    && !d.ends_with(".local")
                                    && !d.ends_with(".internal")
                            })
                    })
                    .ok_or_else(|| {
                        ProxyError::bad_request("Muse browser_open requires a public HTTPS URL")
                    })?;
                Some(json!({"url":target.as_str()}))
            }
        }
        _ => return Err(ProxyError::not_found("Unknown Muse endpoint")),
    };

    ctx.request_id
        .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
    let charge=serde_json::to_vec(&json!({"model":model,"tools":[{"type":if action=="search"{"web_search"}else{"web_fetch"}}]})).unwrap();
    for retry in 0..2 {
        let client = state
            .muse_client(&account, "utilities")
            .map_err(|_| ProxyError::bad_gateway("Muse transport configuration unavailable"))?;
        ctx.attempt_count = Some(retry + 1);
        let token = account
            .access_token
            .as_deref()
            .filter(|s| !s.starts_with("dca:"))
            .ok_or_else(|| ProxyError::unauthorized("Muse inference key unavailable"))?;
        let mut attempt = if payload.is_some() {
            super::super::value_metering::admit(&state, &execution, &ctx, model, &charge).await?
        } else {
            None
        };
        let request = if let Some(doc) = &payload {
            client.post(url.clone()).json(doc)
        } else {
            let mut request = client.get(url.clone());
            for name in ["if-none-match", "if-modified-since"] {
                if let Some(value) = headers.get(name) {
                    request = request.header(name, value);
                }
            }
            request
        };
        super::super::value_metering::mark_sent(&attempt);
        let started = Instant::now();
        let response = request
            .bearer_auth(token)
            .timeout(execution.request_timeout())
            .send()
            .await;
        let status = response
            .as_ref()
            .map_or(StatusCode::BAD_GATEWAY, |r| r.status());
        if let Some(guard) = &attempt {
            guard.mark_upstream_status(status.as_u16());
        }
        if status == StatusCode::UNAUTHORIZED && retry == 0 {
            super::super::value_metering::authentication_rejected(&mut attempt).await;
            renew_muse_key_after_unauthorized(&state, &execution, Some(share), Some(token)).await?;
            let live = revalidate_execution_before_account_lease(
                &state,
                &execution,
                Some(share),
                AppKind::Codex,
            )
            .await?;
            let (next, refreshed) =
                super::super::muse::MuseScope::capture(&execution, &live, &ctx)?;
            if next.owner() != scope.owner() {
                return Err(ProxyError::conflict("Muse binding changed"));
            }
            account = refreshed;
            continue;
        }
        let mut output_headers = HeaderMap::new();
        if action == "config" && (status.is_success() || status == StatusCode::NOT_MODIFIED) {
            if let Ok(reply) = &response {
                for name in ["etag", "last-modified", "expires", "cache-control"] {
                    if let Some(v) = reply.headers().get(name) {
                        output_headers.insert(name, v.clone());
                    }
                }
                let policy = output_headers
                    .get("cache-control")
                    .and_then(|h| h.to_str().ok())
                    .unwrap_or_default()
                    .split(',')
                    .map(str::trim)
                    .filter(|item| {
                        !item.is_empty()
                            && !item.eq_ignore_ascii_case("private")
                            && !item.eq_ignore_ascii_case("public")
                            && !item.to_ascii_lowercase().starts_with("s-maxage")
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut cache = String::from("private");
                if !policy.is_empty() {
                    cache.push_str(", ");
                    cache.push_str(&policy);
                }
                output_headers.insert(
                    "cache-control",
                    http::HeaderValue::from_str(&cache)
                        .unwrap_or_else(|_| http::HeaderValue::from_static("private")),
                );
            }
            if status == StatusCode::NOT_MODIFIED {
                return Ok((status, output_headers).into_response());
            }
        }
        let mut error_body = None;
        let reply = async {
            let mut response = response
                .map_err(|_| ProxyError::bad_gateway("Muse utility service is unreachable"))?;
            if !status.is_success() {
                let bytes =
                    crate::infra::http::read_response_body_limited(&mut response, 128 * 1024)
                        .await
                        .unwrap_or_default();
                let doc = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let failure = super::super::muse::ModelObservation {
                    state: state.clone(),
                    account: account.clone(),
                    model: String::new(),
                }
                .error(
                    &doc,
                    Some(status.as_u16()),
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|h| h.to_str().ok()),
                )
                .await;
                if let Some(delay) = failure.retry {
                    output_headers.insert("retry-after", delay.into());
                }
                error_body = Some(json!({"error":failure.public()}));
                return Err(ProxyError {
                    status,
                    message: failure.code.into(),
                });
            }
            let bytes =
                crate::infra::http::read_response_body_limited(&mut response, 2 * 1024 * 1024)
                    .await
                    .map_err(|_| ProxyError::bad_gateway("Invalid Muse utility response"))?;
            serde_json::from_slice::<Value>(&bytes)
                .map_err(|_| ProxyError::bad_gateway("Invalid Muse utility response"))
        }
        .await;
        if payload.is_some() {
            if reply.is_ok() {
                let key = if action == "search" {
                    "tool.web_search"
                } else {
                    "tool.web_fetch"
                };
                ctx.value_resources = Some(crate::domain::usage::value_pricing::ResourceUsage {
                    codex_receipt: None,
                    response_id: None,
                    quantities: [(key.into(), 1)].into(),
                    source: "muse_cli_result".into(),
                    estimated: false,
                    version: crate::domain::usage::value_pricing::RESOURCE_ESTIMATE_VERSION.into(),
                });
            }
            let status = reply.as_ref().err().map_or(status, |e| e.status);
            log_usage(
                &state,
                &execution.stored,
                status.as_u16(),
                started.elapsed().as_millis(),
                UsageModelMetadata {
                    model: Some(model.into()),
                    actual_model: Some(model.into()),
                    ..Default::default()
                },
                TokenUsage::default(),
                ctx.clone(),
            )
            .await;
            record_share_invocation_result(
                &state,
                Some(share),
                ctx.user_email.as_deref(),
                ctx.started_at_ms,
                TokenUsage::default(),
            )
            .await;
        }
        return Ok(super::super::value_metering::response(
            (
                status,
                output_headers,
                axum::Json(match error_body {
                    Some(body) => body,
                    None => reply?,
                }),
            )
                .into_response(),
            attempt,
        ));
    }
    Err(ProxyError::unauthorized("Muse authorization rejected"))
}
