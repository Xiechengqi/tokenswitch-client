// A provider diagnostic pins its saved account and model policy. No Share,
// fake grant or health-check exemption participates in this invocation.
pub(crate) async fn codex_image_probe(
    state: ServerState,
    mut execution: ProviderExecution,
    mode: &str,
    run: bool,
) -> Result<Value, ProxyError> {
    let policy = crate::domain::usage::image::CodexImagePolicy::from_plan(&execution.plan)
        .ok_or_else(|| ProxyError::bad_request("Codex OAuth provider required"))?;
    let chat = mode == "chat";
    let direct = mode == "images";
    if !matches!(mode, "images" | "images-bridge" | "chat")
        || (chat
            && (policy.chat == "disabled"
                || codex_image_tool_strip_policy(&execution.stored)
                    == CodexImageToolStripPolicy::Always))
        || (!chat && policy.api == "disabled")
    {
        return Err(ProxyError::bad_request(
            "Image mode disabled on the saved provider",
        ));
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
        match &execution.plan.model_policy {
            crate::domain::providers::runtime::RuntimeModelPolicy::Single { upstream_model } => {
                upstream_model.as_str()
            }
            _ => execution
                .plan
                .test_model
                .as_deref()
                .unwrap_or("gpt-6.2-sol"),
        }
    } else {
        &policy.driver
    }
    .to_string();
    if !direct
        && super::codex_models::manifest_contains_model(&execution.runtime_stored_view(), &model)
            == Some(false)
    {
        return Err(ProxyError::bad_request(
            "Text model is missing from the account catalog",
        ));
    }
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
    let observation = scope
        .as_ref()
        .and_then(|s| s.observed(&accounts, super::codex_hosted_images::now_ms()));
    let evidence = match observation {
        Some(ImageObservation::Supported) => "supported",
        Some(ImageObservation::Unsupported) => "unsupported",
        _ => "unknown",
    };
    let mut result = json!({
        "model":model, "mode":mode, "active":chat||policy.api==mode,
        "imageModel":"gpt-image-2", "evidence":evidence
    });
    if !run {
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
            state,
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
            state, execution, headers, prepared, context, guard, None,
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
        result["evidence"] = json!("supported");
        result["ok"] = json!(true);
    } else {
        result["ok"] = json!(false);
        result["error"] = json!(body
            .pointer("/error/code")
            .and_then(Value::as_str)
            .filter(|s| s.len() < 96 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .unwrap_or("missing_final_image"));
    }
    Ok(result)
}
