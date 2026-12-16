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
        RuntimeModelPolicy::Passthrough { .. } => {
            selected.unwrap_or(crate::domain::providers::model::DEFAULT_CODEX_IMAGE_RESPONSES_MODEL)
        }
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
    ensure_codex_catalog_account(execution, &state.accounts_snapshot().await)?;
    let mut models = super::codex_models::image_chat_models(&execution.runtime_stored_view())
        .ok_or_else(|| ProxyError::bad_gateway("image_test_catalog_unavailable"))?;
    models.retain(|m| codex_probe_chat_model(execution, Some(m)).is_ok());
    Ok(json!({"models":models, "preferred":preferred}))
}

// A provider diagnostic pins its saved account and model policy. No Share,
// fake grant or health-check exemption participates in this invocation.
pub(crate) async fn codex_image_probe(
    state: ServerState,
    mut execution: ProviderExecution,
    mode: &str,
    chat_model: Option<&str>,
    run: bool,
) -> Result<Value, ProxyError> {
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
        "gpt-image-2"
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
    let mut dims = vec![model.as_str(), "gpt-image-2"];
    if chat {
        dims.push("generate");
    }
    dims.push("");
    let scope = CodexImageScope::new(&execution.plan, &accounts, operation, &dims);
    let mut result = json!({
        "model":model, "mode":mode, "active":chat||policy.api==mode,
        "imageModel":"gpt-image-2", "requestedSize":"1024x1024", "quality":"medium"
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
        let body = json!({"model":model,"messages":[{"role":"user","content":prompt}],"tools":[{"type":"image_generation","model":"gpt-image-2","action":"generate","size":"1024x1024","quality":"medium","output_format":"png"}],"tool_choice":{"type":"image_generation"},"max_tool_calls":1,"stream":false});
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
            "model":"gpt-image-2","prompt":prompt,"quality":"medium",
            "size":"1024x1024","stream":false
        });
        let prepared = codex_images_generation_request(payload.to_string().as_bytes())?;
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
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| ProxyError::bad_gateway("Invalid image test response"))?;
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
    if let Some(data) = image.filter(|_| status.is_success() && body.get("error").is_none()) {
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
        result["error"] = json!(body
            .pointer("/error/code")
            .and_then(Value::as_str)
            .filter(|s| s.len() < 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .unwrap_or("missing_final_image"));
    }
    // Either a success or an explicit rejection can change the stored
    // observation. Deduplication need not start a new 30 minute window.
    add_evidence(&mut result, &state.accounts_snapshot().await);
    Ok(result)
}
