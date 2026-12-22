// Diagnostics use chat wire IDs, never health probe specifications such as
// "model@low". An explicit reasoning effort would also change the evidence
// scope, making the result unusable for Chat Completions auto-injection.
fn codex_probe_chat_model<'a>(
    execution: &'a ProviderExecution,
    selected: Option<&'a str>,
) -> Result<&'a str, ProxyError> {
    use crate::domain::providers::runtime::RuntimeModelPolicy;
    let model = match &execution.plan.model_policy {
        RuntimeModelPolicy::Single { upstream_model } => {
            if selected.is_some_and(|id| id != upstream_model) {
                return Err(ProxyError::bad_request("image_test_fixed_model"));
            }
            upstream_model.as_str()
        }
        RuntimeModelPolicy::Passthrough { .. } => selected
            .or_else(|| {
                execution
                    .plan
                    .health_probe_model()
                    .map(|spec| spec.split(['@', '#']).next().unwrap_or_default().trim())
            })
            .unwrap_or(crate::domain::providers::model::DEFAULT_CODEX_IMAGE_RESPONSES_MODEL),
    };
    if model.is_empty()
        || model.len() > 128
        || model.to_ascii_lowercase().starts_with("gpt-image-")
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(ProxyError::bad_request("image_test_invalid_model"));
    }
    ProxyError::check_requested_model(&execution.plan.model_policy, Some(model))?;
    Ok(model)
}

fn codex_probe_chat_enabled(execution: &ProviderExecution) -> bool {
    codex_chat_images(&execution.plan) != CodexChatImageMode::Disabled
        && codex_image_tool_strip_policy(&execution.stored) != CodexImageToolStripPolicy::Always
}

// A Codex rejection may only contain {"detail":"Unsupported parameter: ..."}.
// Never return or persist arbitrary messages, prompts, or parameter values.
fn codex_probe_failure(status: StatusCode, body: &Value) -> (&'static str, Option<&'static str>) {
    if status.is_success() && body["error"].is_null() && body["detail"].is_null() {
        return if body.is_object() {
            ("missing_final_image", None)
        } else {
            ("invalid_image_response", None)
        };
    }
    let error = [&body["error"], &body["detail"]["error"], &body["detail"]]
        .into_iter()
        .find(|v| v.is_object())
        .unwrap_or(body);
    let rejected = [&error["message"], &body["detail"], &body["error"], body]
        .into_iter()
        .filter_map(Value::as_str)
        .find_map(|s| {
            let (label, field) = s.split_once(':')?;
            let label = label.trim();
            (label.eq_ignore_ascii_case("Unsupported parameter")
                || label.eq_ignore_ascii_case("Unknown parameter"))
            .then(|| field.trim().trim_matches(['\'', '"', '`', '.']))
        });
    let field = error["param"].as_str().or(rejected);
    let param = [
        "max_tool_calls",
        "parallel_tool_calls",
        "tool_choice",
        "tools",
        "tools[0].type",
        "tools[0].action",
        "tools[0].model",
        "tools[0].size",
        "tools[0].quality",
        "tools[0].output_format",
        "image_generation",
        "model",
        "input",
        "size",
        "quality",
        "output_format",
        "reasoning.effort",
        "service_tier",
        "stream",
        "store",
    ]
    .into_iter()
    .find(|name| Some(*name) == field);
    let code = error["code"].as_str().or_else(|| error["type"].as_str());
    let reason = match code {
        Some("unsupported_parameter" | "unknown_parameter") => "unsupported_parameter",
        _ if rejected.is_some() => "unsupported_parameter",
        _ => [
            "model_not_found",
            "image_text_model_unavailable",
            "permission_denied",
            "provider_access_denied",
            "content_policy_violation",
            "rate_limit_exceeded",
            "insufficient_quota",
            "invalid_request_error",
            "image_generation_failed",
            "image_generation_unavailable",
            "image_response_error",
        ]
        .into_iter()
        .find(|name| Some(*name) == code)
        .unwrap_or(match status {
            StatusCode::TOO_MANY_REQUESTS => "rate_limit_exceeded",
            _ if status.is_client_error() => "image_request_rejected",
            _ => "image_request_failed",
        }),
    };
    (reason, param)
}

fn codex_probe_response_body(status: StatusCode, bytes: &[u8]) -> Value {
    if status.is_success() {
        return serde_json::from_slice(bytes).unwrap_or(Value::Null);
    }
    if bytes.len() > 64 * 1024 {
        return Value::Null;
    }
    serde_json::from_slice(bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(bytes).into_owned()))
}

fn codex_probe_error_log(
    context: &UsageLogContext,
    status: StatusCode,
    bytes: &[u8],
) -> Option<String> {
    if status.is_success() || !context.image_summary.as_ref()?.is_test {
        return None;
    }
    let body = codex_probe_response_body(status, bytes);
    let (code, param) = codex_probe_failure(status, &body);
    Some(match param {
        Some(name) => format!("{code} ({name})"),
        None => code.to_owned(),
    })
}

pub(crate) async fn codex_image_models(
    state: &ServerState,
    execution: &ProviderExecution,
    force: bool,
) -> Result<Value, ProxyError> {
    if !codex_probe_chat_enabled(execution) {
        return Err(ProxyError::bad_request("image_test_disabled"));
    }
    let accounts = state.accounts_snapshot().await;
    super::router::ensure_codex_oauth_binding(&execution.stored, &accounts)?;
    ensure_codex_catalog_account(execution, &accounts)?;
    let preferred = codex_probe_chat_model(execution, None).ok();
    refresh_codex_manifest(state, execution, force).await?;
    let accounts = state.accounts_snapshot().await;
    ensure_codex_catalog_account(execution, &accounts)?;
    let mut models = super::codex_models::image_chat_models(&execution.runtime_stored_view())
        .ok_or_else(|| ProxyError::bad_gateway("image_test_catalog_unavailable"))?;
    models.retain(|m| codex_probe_chat_model(execution, Some(m)).is_ok());
    let now = super::codex_hosted_images::now_ms();
    let mut verification = std::collections::BTreeMap::new();
    for model in &models {
        let status = |operation| {
            let scope = CodexImageScope::new(
                &execution.plan,
                &accounts,
                operation,
                &[
                    model.as_str(),
                    CODEX_IMAGES_DEFAULT_TOOL_MODEL,
                    "generate",
                    "",
                ],
            );
            let remaining = scope.as_ref().and_then(|s| s.remaining_ms(&accounts, now));
            let state = scope.and_then(|s| s.observed(&accounts, now));
            json!({"state": state, "remainingMs": remaining})
        };
        verification.insert(
            model.as_str(),
            json!({
                "http": status(CodexImageOperation::HostedHttp),
                "ws": status(CodexImageOperation::HostedWebSocket)
            }),
        );
    }
    Ok(json!({"models":models, "preferred":preferred, "verification": verification}))
}

// A provider diagnostic pins its saved account and model policy. No Share,
// fake grant or health-check exemption participates in this invocation.
#[cfg(test)]
async fn codex_image_probe(
    state: ServerState,
    execution: ProviderExecution,
    mode: &str,
    chat_model: Option<&str>,
    run: bool,
) -> Result<Value, ProxyError> {
    codex_image_probe_for_model(
        state,
        execution,
        mode,
        chat_model,
        CODEX_IMAGES_DEFAULT_TOOL_MODEL,
        run,
    )
    .await
}

pub(crate) async fn codex_image_probe_for_model(
    state: ServerState,
    mut execution: ProviderExecution,
    mode: &str,
    chat_model: Option<&str>,
    image_model: &str,
    run: bool,
) -> Result<Value, ProxyError> {
    if !crate::domain::usage::image::image_supported(image_model, false, true) {
        return Err(ProxyError::bad_request("image_test_invalid_model"));
    }
    let policy = crate::domain::usage::image::CodexImagePolicy::from_plan(&execution.plan)
        .ok_or_else(|| ProxyError::bad_request("Codex OAuth provider required"))?;
    let chat = mode == "chat";
    let direct = mode == "images";
    if !chat && chat_model.is_some() {
        return Err(ProxyError::bad_request("image_test_invalid_model"));
    }
    if !matches!(mode, "images" | "images-bridge" | "chat")
        || (chat && !codex_probe_chat_enabled(&execution))
        || (!chat && policy.api == "disabled")
    {
        return Err(ProxyError::bad_request("image_test_disabled"));
    }
    let accounts = state.accounts_snapshot().await;
    super::router::ensure_codex_oauth_binding(&execution.stored, &accounts)?;
    super::router::ensure_provider_account_usage_available(
        &execution.stored,
        &accounts,
        super::codex_hosted_images::now_ms() as u128,
    )?;
    let model = if direct {
        image_model
    } else if chat {
        let id = codex_probe_chat_model(&execution, chat_model)?;
        let listed = super::codex_models::image_chat_models(&execution.runtime_stored_view())
            .ok_or_else(|| ProxyError::bad_request("image_test_catalog_unavailable"))?;
        if !listed.iter().any(|row| row == id) {
            return Err(ProxyError::bad_request("image_test_model_missing"));
        }
        id
    } else {
        if super::codex_models::manifest_contains_model(
            &execution.runtime_stored_view(),
            &policy.driver,
        ) == Some(false)
        {
            return Err(ProxyError::bad_request("image_test_model_missing"));
        }
        &policy.driver
    }
    .to_owned();
    ensure_codex_catalog_account(&execution, &accounts)?;
    let operation = if chat {
        CodexImageOperation::HostedHttp
    } else if direct {
        CodexImageOperation::DirectGeneration
    } else {
        CodexImageOperation::ResponsesGeneration
    };
    let mut dims = vec![model.as_str(), image_model];
    if chat {
        dims.push("generate");
    }
    dims.push("");
    let scope = CodexImageScope::new(&execution.plan, &accounts, operation, &dims);
    let mut result = json!({
        "model":model, "mode":mode, "active":chat||policy.api==mode,
        "imageModel":image_model, "requestedSize":"1024x1024", "quality":"medium"
    });
    let add_evidence =
        |result: &mut Value, accounts: &crate::domain::accounts::store::AccountStore| {
            let now = super::codex_hosted_images::now_ms();
            let observed = scope.as_ref().and_then(|s| s.observed(accounts, now));
            result["evidence"] = json!(match observed {
                Some(ImageObservation::Supported) => "supported",
                Some(ImageObservation::Unsupported) => "unsupported",
                _ => "unknown",
            });
            result["evidenceRemainingMs"] =
                json!(scope.as_ref().and_then(|s| s.remaining_ms(accounts, now)));
        };
    if !run {
        add_evidence(&mut result, &accounts);
        return Ok(result);
    }
    super::codex_hosted_images::enforce_access(
        scope.as_ref(),
        &accounts,
        super::codex_hosted_images::now_ms(),
    )?;
    let request_id = format!("req_image_test_{}", uuid::Uuid::new_v4().simple());
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        "x-tokenswitch-request-id",
        HeaderValue::from_str(&request_id)
            .map_err(|_| ProxyError::bad_request("invalid image test id"))?,
    );
    let prompt = "Generate one image of a small blue circle centered on a plain white background.";
    let started = Instant::now();
    let response = if chat {
        // Codex OAuth can reject max_tool_calls before starting generation.
        // This saved-account test has no Share or associated tool billing plan.
        let body = json!({
            "model": model,
            "messages": [{"role":"user","content":prompt}],
            "tools": [{
                "type":"image_generation", "model":image_model, "action":"generate",
                "size":"1024x1024", "quality":"medium", "output_format":"png"
            }],
            "tool_choice": {"type":"image_generation"},
            "parallel_tool_calls": false,
            "stream": false
        });
        Box::pin(forward_provider_test(
            state.clone(),
            ProxyRoute::CodexChatCompletions,
            execution,
            None,
            headers,
            Bytes::from(body.to_string()),
        ))
        .await?
    } else {
        // The transport is changed in this single execution clone only.
        Arc::make_mut(&mut execution.plan).driver_options.insert(
            "codexImageTransport".into(),
            json!(if direct { "images" } else { "responses" }),
        );
        let payload = json!({
            "model":image_model,"prompt":prompt,"quality":"medium",
            "size":"1024x1024","stream":false
        });
        let mut prepared = codex_images_generation_request(payload.to_string().as_bytes())?;
        prepared.diagnostic = true;
        let guard = acquire_account_in_flight(
            &state,
            &execution.stored,
            &accounts,
            &state.account_in_flight.snapshot(),
        )?;
        let context = request_context_from_headers(&headers);
        Box::pin(forward_codex_images_request(
            state.clone(),
            execution,
            headers,
            prepared,
            context,
            guard,
            None,
        ))
        .await?
    };
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), CODEX_IMAGES_MAX_OUTPUT_BYTES * 2)
        .await
        .map_err(|_| ProxyError::bad_gateway("Invalid or oversized image test response"))?;
    let body = codex_probe_response_body(status, &bytes);
    result["requestId"] = json!(request_id);
    result["latencyMs"] = json!(started.elapsed().as_millis());
    result["status"] = json!(status.as_u16());
    let image = if chat {
        body.pointer("/choices/0/message/images/0/image_url/url")
            .and_then(Value::as_str)
            .and_then(|uri| uri.split_once(";base64,").map(|(_, v)| v))
    } else {
        body.pointer("/data/0/b64_json").and_then(Value::as_str)
    };
    if let Some(data) = image.filter(|_| status.is_success() && body["error"].is_null()) {
        let mime = super::codex_hosted_images::image_mime(data, None)?;
        let encoded = data.to_owned();
        let (width, height, preview) = tokio::task::spawn_blocking(move || {
            use base64::Engine as _;
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&encoded)
                .ok()?;
            let mut reader = image::ImageReader::new(std::io::Cursor::new(decoded))
                .with_guessed_format()
                .ok()?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(4096);
            limits.max_image_height = Some(4096);
            limits.max_alloc = Some(80 * 1024 * 1024);
            reader.limits(limits);
            let pixels = reader.decode().ok()?;
            Some((
                pixels.width(),
                pixels.height(),
                format!("data:{mime};base64,{encoded}"),
            ))
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| ProxyError::bad_gateway("Invalid or incomplete image"))?;
        result["width"] = json!(width);
        result["height"] = json!(height);
        result["preview"] = Value::String(preview);
        result["format"] = json!(mime.strip_prefix("image/").unwrap_or(mime));
        result["specMismatch"] = json!(width != 1024 || height != 1024);
        result["ok"] = json!(true);
    } else {
        result["ok"] = json!(false);
        let (code, param) = codex_probe_failure(status, &body);
        result["error"] = json!(code);
        if let Some(name) = param {
            result["param"] = json!(name);
        }
    }
    // Either a success or an explicit rejection can change the stored
    // observation. Deduplication need not start a new 30 minute window.
    add_evidence(&mut result, &state.accounts_snapshot().await);
    Ok(result)
}
