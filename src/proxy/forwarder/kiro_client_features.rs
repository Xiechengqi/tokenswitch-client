#[derive(Default)]
struct KiroFeatureAttempts {
    deadline: Option<tokio::time::Instant>,
    compact: bool,
    incarnation: std::sync::OnceLock<u64>,
    generations: std::sync::atomic::AtomicU32,
    recovery_used: AtomicBool,
    output_committed: AtomicBool,
}

impl KiroFeatureAttempts {
    // Recreated accounts may have the same id and identity generation. Ordinary
    // token rotation is allowed, changing the account instance mid-turn is not.
    fn check_account(&self, accounts: &AccountStore, id: &str) -> Result<(), ProxyError> {
        let current = accounts
            .account_incarnation(id)
            .ok_or_else(|| ProxyError::conflict("Kiro feature account unavailable"))?;
        if *self.incarnation.get_or_init(|| current) != current {
            return Err(ProxyError::conflict(
                "Kiro feature account changed during request",
            ));
        }
        Ok(())
    }

    fn recovery_available(&self) -> bool {
        !self.output_committed.load(Ordering::SeqCst) && !self.recovery_used.load(Ordering::SeqCst)
    }
}

// A public request owns the terminal outcome. Each buffered generation owns
// supplemental tokens and its own USD admission, including on cancellation.
struct KiroFeatureReceipt {
    state: ServerState,
    stored: StoredProvider,
    context: Option<UsageLogContext>,
    model: UsageModelMetadata,
    started: Instant,
    usage: TokenUsage,
    attempts: Arc<KiroFeatureAttempts>,
    supplemental: bool,
}

impl KiroFeatureReceipt {
    fn ordinary(
        state: &ServerState,
        stored: &StoredProvider,
        context: &UsageLogContext,
        model: &UsageModelMetadata,
        started: Instant,
    ) -> Self {
        let attempts = Arc::new(KiroFeatureAttempts::default());
        attempts
            .generations
            .store(context.attempt_count.unwrap_or(1), Ordering::SeqCst);
        Self {
            state: state.clone(),
            stored: stored.clone(),
            context: Some(context.clone()),
            model: model.clone(),
            started,
            usage: TokenUsage::default(),
            attempts,
            supplemental: false,
        }
    }

    fn new(
        options: &ClaudeKiroForwardOptions,
        canonical: &kiro_provider::CanonicalRequest,
        supplemental: bool,
    ) -> Self {
        let mut context = options.request_context.clone();
        if supplemental {
            context.parent_request_id = context.request_id.take();
            context.request_id = Some(crate::domain::sharing::quota_cycle::opaque_id());
            context.record_kind = UsageRecordKind::InternalSupplemental;
            context.data_source = Some("kiro_internal_generation".into());
            context.is_streaming = false;
        } else {
            // All billable tokens are carried by the generation receipts.
            context.usage_state = Some(UsageState::NotApplicable);
        }
        Self {
            state: options.state.clone(),
            stored: options.stored.clone(),
            context: Some(context),
            model: routed_model_metadata(
                &canonical.response_model,
                &canonical.actual_model,
                canonical.runtime_request.actual_model_source.as_deref(),
                "kiro_model_resolver",
            ),
            started: options.started,
            usage: TokenUsage::default(),
            attempts: options.feature_attempts.clone().expect("feature request"),
            supplemental,
        }
    }

    async fn begin_generation(&self) {
        let mut context = self.context.as_ref().expect("open receipt").clone();
        if context.share_id.is_some() {
            // Establish the child Market receipt before per-attempt quota admission.
            context.usage_state = Some(UsageState::Pending);
            context.outcome = Some(UsageOutcome::Pending);
            log_usage(
                &self.state,
                &self.stored,
                200,
                0,
                self.model.clone(),
                TokenUsage::default(),
                context,
            )
            .await;
        }
    }

    fn observe_terminal(&mut self, message: &Value) {
        if message["status"] == "failed" {
            if let Some(context) = &mut self.context {
                context.outcome = Some(UsageOutcome::UpstreamError);
                context.failure_kind = message
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
        }
    }

    fn settle(&mut self, status: u16, cancelled: bool) -> Option<tokio::task::JoinHandle<()>> {
        let mut context = self.context.take()?;
        context.attempt_count = Some(self.attempts.generations.load(Ordering::SeqCst).max(1));
        if cancelled {
            context.outcome = Some(UsageOutcome::Interrupted);
            context.stream_status = Some("client_cancelled".into());
            if self.supplemental && !self.usage.has_observation() {
                context.usage_state = Some(UsageState::Interrupted);
            }
        } else if context.is_streaming {
            let failed = status >= 400 || context.outcome == Some(UsageOutcome::UpstreamError);
            context.stream_status = Some(if failed { "failed" } else { "completed" }.into());
        }
        let state = self.state.clone();
        let stored = self.stored.clone();
        let model = self.model.clone();
        let usage = self.usage;
        let elapsed = self.started.elapsed().as_millis();
        Some(tokio::spawn(self.state.track_usage_finalizer(async move {
            log_invocation_usage(&state, &stored, status, elapsed, model, usage, context).await;
        })))
    }

    async fn finish(&mut self, status: u16) -> Result<(), ProxyError> {
        if let Some(task) = self.settle(status, false) {
            task.await.map_err(ProxyError::bad_gateway)?;
        }
        Ok(())
    }
}

impl Drop for KiroFeatureReceipt {
    fn drop(&mut self) {
        if self
            .attempts
            .deadline
            .is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
        {
            self.settle(504, false);
        } else {
            self.settle(499, true);
        }
    }
}

struct KiroFeatureMessage {
    value: Value,
    _memory: Option<RequestMemoryReservation>,
}

struct KiroSearchResult {
    content: Vec<Value>,
    _memory: Option<RequestMemoryReservation>,
}

fn kiro_timeout(phase: &str) -> ProxyError {
    ProxyError {
        status: StatusCode::GATEWAY_TIMEOUT,
        message: format!("Kiro {phase} timeout"),
    }
}

fn kiro_transport_error(error: StreamReadError) -> ProxyError {
    match error {
        StreamReadError::Normalization(error) => error,
        StreamReadError::Upstream(error) if error.is_timeout() => kiro_timeout("generation"),
        StreamReadError::Upstream(_) => ProxyError::bad_gateway("Kiro response read failed"),
        StreamReadError::Timeout { .. } => kiro_timeout("first frame"),
    }
}

async fn read_kiro_feature_generation(
    response: reqwest::Response,
    budget: Option<&RequestMemoryBudget>,
    receipt: &mut KiroFeatureReceipt,
    context_window: u64,
    mut deadline: Option<tokio::time::Instant>,
    timeouts: StreamTimeoutConfig,
) -> Result<ResponseDecodeResult, ProxyError> {
    let limit =
        PROXY_BUFFERED_RESPONSE_BODY_LIMIT_BYTES.min(crate::infra::resources::limits().body_bytes);
    let too_large =
        || ProxyError::bad_gateway("Kiro generation exceeds the buffered response limit");
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    let headers = response.headers().clone();
    let mut stream =
        prepare_claude_streaming_response(response, &headers, timeouts, deadline, limit, budget)
            .await
            .map_err(|e| match e {
                StreamingResponsePreparationError::Transport(e) => kiro_transport_error(e),
                StreamingResponsePreparationError::Memory(e)
                | StreamingResponsePreparationError::Protocol(e) => e,
            })?
            .inner;
    let reservation = budget
        .map(|b| b.reserve(RequestMemoryComponent::TransportPending, 0))
        .transpose()
        .map_err(|e| e.into_proxy_error())?;
    let mut observer = kiro::client_features::BufferedUsage::new(context_window);
    let mut body = Vec::new();
    let mut phase = "first frame";
    loop {
        let next = if let Some(at) = deadline {
            if tokio::time::Instant::now() >= at {
                return Err(kiro_timeout(phase));
            }
            tokio::time::timeout_at(at, stream.try_next())
                .await
                .map_err(|_| kiro_timeout(phase))?
        } else {
            stream.try_next().await
        };
        let Some(chunk) = next.map_err(kiro_transport_error)? else {
            break;
        };
        let size = body.len().saturating_add(chunk.len());
        if size > limit {
            return Err(too_large());
        }
        if let Some(mem) = &reservation {
            mem.resize(size.saturating_mul(4))
                .map_err(|e| e.into_proxy_error())?;
        }
        body.extend_from_slice(&chunk);
        // A partial or corrupt frame never renews the idle deadline.
        if observer
            .observe(&body, &mut receipt.usage)
            .map_err(ProxyError::kiro_tool_json)?
        {
            phase = "idle";
            deadline = timeouts.idle.map(|d| tokio::time::Instant::now() + d);
        }
        if let Some(mem) = &reservation {
            mem.resize(body.capacity())
                .map_err(|e| e.into_proxy_error())?;
        }
    }
    let body = Bytes::from(body);
    Ok(ResponseDecodeResult {
        body: if let Some(mem) = reservation {
            mem.retain_bytes(body)
        } else {
            body
        },
        preserve_content_encoding: false,
    })
}

fn own_kiro_feature_message(
    value: Value,
    memory: Option<RequestMemoryReservation>,
) -> Result<KiroFeatureMessage, ProxyError> {
    if let Some(memory) = &memory {
        memory
            .resize(retained_json_bytes(&value).saturating_mul(2))
            .map_err(|error| error.into_proxy_error())?;
    }
    Ok(KiroFeatureMessage {
        value,
        _memory: memory,
    })
}

fn retain_kiro_feature_output(
    bytes: Bytes,
    memory: Option<RequestMemoryReservation>,
) -> Result<Bytes, ProxyError> {
    match memory {
        Some(memory) => {
            memory
                .resize(bytes.len())
                .map_err(|error| error.into_proxy_error())?;
            Ok(memory.retain_bytes(bytes))
        }
        None => Ok(bytes),
    }
}

async fn forward_kiro_client_features(
    mut options: ClaudeKiroForwardOptions,
    operation: kiro::client_features::Operation,
) -> Result<Response, ProxyError> {
    let attempts = Arc::new(KiroFeatureAttempts {
        deadline: Some(
            tokio::time::Instant::from_std(options.started) + options.execution.request_timeout(),
        ),
        compact: matches!(operation, kiro::client_features::Operation::Compact),
        ..Default::default()
    });
    options.feature_attempts = Some(attempts.clone());
    let mut source: Value = serde_json::from_slice(&options.body)
        .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    let search_policy = match operation {
        kiro::client_features::Operation::Search => {
            kiro::client_features::SearchPolicy::from_request(&source)?
        }
        kiro::client_features::Operation::Compact => Default::default(),
    };
    let streaming = source.get("stream").and_then(Value::as_bool) == Some(true);
    kiro::client_features::prepare_source(&mut source, operation)?;
    let source = Bytes::from(serde_json::to_vec(&source).map_err(ProxyError::bad_gateway)?);
    let mut canonical = kiro_provider::prepare_canonical_request(
        &options.execution,
        &options.stored,
        options.route,
        options.gemini_path.as_deref(),
        &options.headers,
        source,
        &mut options.request_context,
    )?;
    kiro::client_features::prepare_canonical(&mut canonical.request_body, operation)?;
    if matches!(operation, kiro::client_features::Operation::Search) {
        search_policy.prepare_choice(&mut canonical.request_body, true)?;
    }
    canonical.stream_requested = false;
    canonical.runtime_request.stream_requested = false;
    let adapter = canonical.adapter;
    let runtime = canonical.runtime_request.clone();
    options.request_context.is_streaming = streaming;
    let mut receipt = KiroFeatureReceipt::new(&options, &canonical, false);
    if !streaming {
        let output =
            execute_kiro_client_features(&options, canonical, operation, &search_policy, None)
                .await
                .and_then(|message| {
                    receipt.observe_terminal(&message.value);
                    render_kiro_client_feature_json(&options, adapter, &runtime, operation, message)
                });
        receipt
            .finish(output.as_ref().err().map_or(200, |e| e.status.as_u16()))
            .await?;
        let mut response = Response::new(Body::from(output?));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        return Ok(response);
    }
    let route = options.route;
    let stream = async_stream::stream! {
        let mut transform = super::stream_transforms::StreamEventTransformer::new_with_downstream_usage(
            &options.stored, route, runtime.responses_tool_context.clone(),
            runtime.downstream_include_usage,
        );
        let budget = options.request_memory.as_ref();
        let state_memory = budget
            .map(|budget| budget.reserve(RequestMemoryComponent::StreamRetainedState, 0))
            .transpose();
        let mut emitted = 0;
        let result = match state_memory.as_ref() {
            Err(error) => Err(error.into_proxy_error()),
            Ok(state_memory) => {
                let (tx, mut progress) = tokio::sync::mpsc::channel(1);
                let generation = execute_kiro_client_features(&options, canonical, operation, &search_policy, Some(tx));
                tokio::pin!(generation);
                let mut ping = tokio::time::interval(Duration::from_secs(10));
                ping.tick().await;
                let mut finished = None;
                loop {
                    if progress.is_empty() {
                        if let Some(result) = finished.take() {
                            break result;
                        }
                    }
                    tokio::select! {
                        biased;
                        Some((count, frame)) = progress.recv() => {
                            let frame = transform.push(frame).and_then(|bytes| {
                                if let Some(memory) = state_memory {
                                    memory.resize(transform.retained_bytes()).map_err(|e| e.into_proxy_error())?;
                                }
                                retain_request_bytes(bytes, budget, RequestMemoryComponent::NormalizedEvent)
                            });
                            match frame {
                                Ok(bytes) => {
                                    emitted = count;
                                    if !bytes.is_empty() {
                                        attempts.output_committed.store(true, Ordering::SeqCst);
                                        yield Ok::<Bytes, std::io::Error>(bytes);
                                    }
                                }
                                Err(error) => break Err(error),
                            }
                        }
                        result = &mut generation, if finished.is_none() => finished = Some(result),
                        _ = ping.tick() => yield Ok(kiro_provider::downstream_keepalive_frame(route)),
                    }
                }
            }
        };
        let output = result.and_then(|message| {
            receipt.observe_terminal(&message.value);
            render_kiro_client_feature_stream(&options, &mut transform, operation, message, emitted)
        });
        let status = output.as_ref().err().map_or(200, |e| e.status.as_u16());
        let settled = receipt.finish(status).await;
        match settled.and(output) {
            Ok(bytes) => yield Ok(bytes),
            Err(error) => {
                let status = error.status.as_u16();
                let message = error.client_message();
                let frame = stream_terminal_error_frame(ProxyRoute::ClaudeMessages, message, status)
                    .and_then(|frame| transform.push(frame).ok())
                    .filter(|bytes| !bytes.is_empty())
                    .or_else(|| stream_terminal_error_frame(route, message, status));
                if let Some(bytes) = frame {
                    yield Ok(bytes);
                }
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(response)
}

type KiroProgressSender = tokio::sync::mpsc::Sender<(usize, Bytes)>;

async fn emit_kiro_search_blocks(
    tx: Option<&KiroProgressSender>,
    options: &ClaudeKiroForwardOptions,
    message: &Value,
    blocks: &[Value],
    offset: &mut usize,
) -> Result<(), ProxyError> {
    if let Some(tx) = tx {
        let frame = kiro::client_features::message_sse(message, &blocks[*offset..], *offset, false);
        let bytes = retain_request_bytes(
            frame,
            options.request_memory.as_ref(),
            RequestMemoryComponent::NormalizedEvent,
        )?;
        tx.send((blocks.len(), bytes))
            .await
            .map_err(|_| ProxyError::bad_gateway("Kiro downstream closed"))?;
        *offset = blocks.len();
    }
    Ok(())
}

async fn execute_kiro_client_features(
    options: &ClaudeKiroForwardOptions,
    canonical: kiro_provider::CanonicalRequest,
    operation: kiro::client_features::Operation,
    search_policy: &kiro::client_features::SearchPolicy,
    progress: Option<KiroProgressSender>,
) -> Result<KiroFeatureMessage, ProxyError> {
    let deadline = options
        .feature_attempts
        .as_ref()
        .and_then(|a| a.deadline)
        .expect("Kiro feature deadline");
    tokio::time::timeout_at(
        deadline,
        execute_kiro_feature_rounds(options, canonical, operation, search_policy, progress),
    )
    .await
    .map_err(|_| kiro_timeout("request"))?
}

async fn execute_kiro_feature_rounds(
    options: &ClaudeKiroForwardOptions,
    mut canonical: kiro_provider::CanonicalRequest,
    operation: kiro::client_features::Operation,
    search_policy: &kiro::client_features::SearchPolicy,
    progress: Option<KiroProgressSender>,
) -> Result<KiroFeatureMessage, ProxyError> {
    let retained = options
        .request_memory
        .as_ref()
        .map(|budget| {
            budget.reserve(
                RequestMemoryComponent::StreamRetainedState,
                retained_json_bytes(&canonical.request_body).saturating_mul(2),
            )
        })
        .transpose()
        .map_err(|error| error.into_proxy_error())?;
    let mut presentation = Vec::new();
    let mut usage = json!({});
    let mut credit_conflict = false;
    let mut search_ids = std::collections::HashSet::new();
    let mut searches_used = 0;
    let mut emitted = 0;
    let compact = matches!(operation, kiro::client_features::Operation::Compact);
    let attempts = options.feature_attempts.as_ref().expect("feature request");
    let mut round = 0;
    while round <= kiro::client_features::MAX_SEARCH_ROUNDS {
        if !compact
            && (round == kiro::client_features::MAX_SEARCH_ROUNDS
                || searches_used == search_policy.max_uses)
        {
            if let Some(tools) = canonical.request_body["tools"].as_array_mut() {
                tools.retain(|tool| tool["name"] != kiro::client_features::SEARCH_TOOL);
            }
            if round > 0 {
                search_policy.prepare_choice(&mut canonical.request_body, false)?;
            }
        }
        let response = forward_claude_kiro_inner(ClaudeKiroForwardOptions {
            state: options.state.clone(),
            execution: options.execution.clone(),
            stored: options.stored.clone(),
            route: options.route,
            gemini_path: options.gemini_path.clone(),
            headers: options.headers.clone(),
            body: options.body.clone(),
            request_context: options.request_context.clone(),
            account_in_flight_guard: None,
            share_invocation_guard: None,
            started: options.started,
            request_memory: options.request_memory.clone(),
            timing: options.timing.clone(),
            feature_attempts: options.feature_attempts.clone(),
            canonical_override: Some(canonical.clone()),
            canonical_response: true,
        })
        .await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(
            response.into_body(),
            PROXY_BUFFERED_RESPONSE_BODY_LIMIT_BYTES,
        )
        .await
        .map_err(ProxyError::bad_gateway)?;
        let response_memory = options
            .request_memory
            .as_ref()
            .map(|budget| {
                budget.reserve(
                    RequestMemoryComponent::SemanticPrelude,
                    bytes.len().saturating_mul(4),
                )
            })
            .transpose()
            .map_err(|error| error.into_proxy_error())?;
        let mut message: Value = if status.is_success() {
            serde_json::from_slice(&bytes).map_err(ProxyError::bad_gateway)?
        } else if compact
            && matches!(
                status,
                StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE
            )
            && kiro::client_features::exact_error_code(&bytes, "CONTENT_LENGTH_EXCEEDS_THRESHOLD")
        {
            json!({"id":format!("msg_{}",crate::domain::sharing::quota_cycle::opaque_id()),"type":"message",
                "role":"assistant","model":canonical.response_model,"content":[],"usage":{},
                "stop_reason":"model_context_window_exceeded"})
        } else {
            return Err(kiro::errors::failure(status, &headers, &bytes));
        };
        kiro::client_features::append_usage(&mut usage, &message["usage"], &mut credit_conflict);
        if compact {
            if attempts.recovery_available() {
                let retry = match message["stop_reason"].as_str() {
                    Some("model_context_window_exceeded") => {
                        kiro::client_features::bound_compact_tool_outputs(
                            &mut canonical.request_body,
                        )
                    }
                    Some("tool_use") => {
                        kiro::client_features::inert_compact_history(&mut canonical.request_body);
                        true
                    }
                    _ => false,
                };
                if retry {
                    if let Some(memory) = &retained {
                        memory
                            .resize(retained_json_bytes(&canonical.request_body).saturating_mul(2))
                            .map_err(|e| e.into_proxy_error())?;
                    }
                    attempts.recovery_used.store(true, Ordering::SeqCst);
                    tracing::debug!(reason = ?message["stop_reason"], "Kiro summary recovery");
                    continue;
                }
            }
            message["usage"] = usage;
            let response = kiro::client_features::compact_response(&message)?;
            return own_kiro_feature_message(response, response_memory);
        }
        if searches_used > 0 && kiro::client_features::empty_continuation(&message) {
            if attempts.recovery_available() && emitted == 0 {
                // Retry only the final generation, never execute the MCP call twice.
                attempts.recovery_used.store(true, Ordering::SeqCst);
                continue;
            }
            return Err(ProxyError::bad_gateway(
                "Kiro returned an empty search continuation",
            ));
        }
        let calls = kiro::client_features::search_calls(&message)?;
        if calls.is_empty() || message["stop_reason"] == "refusal" {
            kiro::client_features::finish_structured(&mut message, &canonical.request_body);
            presentation.extend(message["content"].as_array().cloned().unwrap_or_default());
            message["content"] = Value::Array(presentation);
            message["usage"] = usage;
            return own_kiro_feature_message(message, response_memory);
        }
        if round == kiro::client_features::MAX_SEARCH_ROUNDS
            || searches_used + calls.len() > search_policy.max_uses
        {
            return Err(ProxyError::bad_gateway(
                "Kiro exceeded the hosted search round limit",
            ));
        }
        if calls.iter().any(|(id, _)| !search_ids.insert(id.clone())) {
            return Err(ProxyError::bad_gateway(
                "Kiro hosted search repeated a tool call ID",
            ));
        }
        let mut results = Vec::new();
        for block in message["content"].as_array().into_iter().flatten() {
            if block["type"] != "tool_use" || block["name"] != kiro::client_features::SEARCH_TOOL {
                presentation.push(block.clone());
                continue;
            }
            let id = block["id"].as_str().expect("validated search call id");
            let query = calls
                .iter()
                .find(|(call_id, _)| call_id == id)
                .map(|(_, query)| query.as_str())
                .expect("validated query");
            let server_id = format!("srvtoolu_{id}");
            presentation.push(json!({"type":"server_tool_use","id":server_id,"name":"web_search","input":{"query":query}}));
            emit_kiro_search_blocks(
                progress.as_ref(),
                options,
                &message,
                &presentation,
                &mut emitted,
            )
            .await?;
            let mut search_result = execute_kiro_hosted_search(options, query).await?;
            searches_used += 1;
            search_policy.filter(&mut search_result.content);
            let found = &search_result.content;
            usage["server_tool_use"] = json!({"web_search_requests":searches_used});
            presentation.push(
                json!({"type":"web_search_tool_result","tool_use_id":server_id,"content":found}),
            );
            emit_kiro_search_blocks(
                progress.as_ref(),
                options,
                &message,
                &presentation,
                &mut emitted,
            )
            .await?;
            results.push(json!({"type":"tool_result","tool_use_id":id,"content":serde_json::to_string(found).map_err(ProxyError::bad_gateway)?}));
            if let Some(memory) = &retained {
                let presentation_bytes =
                    presentation.iter().map(retained_json_bytes).sum::<usize>();
                let result_bytes = results.iter().map(retained_json_bytes).sum::<usize>();
                memory
                    .resize(
                        retained_json_bytes(&canonical.request_body)
                            .saturating_mul(2)
                            .saturating_add(presentation_bytes)
                            .saturating_add(result_bytes),
                    )
                    .map_err(|error| error.into_proxy_error())?;
            }
        }
        if message["content"].as_array().is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block["type"] == "tool_use" && block["name"] != kiro::client_features::SEARCH_TOOL
            })
        }) {
            message["content"] = Value::Array(presentation);
            message["usage"] = usage;
            return own_kiro_feature_message(message, response_memory);
        }
        let messages = canonical.request_body["messages"]
            .as_array_mut()
            .expect("canonical messages");
        messages.push(json!({"role":"assistant","content":message["content"]}));
        messages.push(json!({"role":"user","content":results}));
        round += 1;
        search_policy.prepare_choice(&mut canonical.request_body, false)?;
        if let Some(memory) = &retained {
            memory
                .resize(
                    retained_json_bytes(&canonical.request_body)
                        .saturating_mul(2)
                        .saturating_add(
                            presentation.iter().map(retained_json_bytes).sum::<usize>(),
                        ),
                )
                .map_err(|error| error.into_proxy_error())?;
        }
    }
    Err(ProxyError::bad_gateway(
        "Kiro hosted search did not complete",
    ))
}

async fn execute_kiro_hosted_search(
    options: &ClaudeKiroForwardOptions,
    query: &str,
) -> Result<KiroSearchResult, ProxyError> {
    let attempts = options.feature_attempts.as_ref().expect("hosted search");
    let (provider_type, account_id, generation) = options
        .execution
        .managed_account_identity_target()
        .ok_or_else(|| ProxyError::bad_request("Kiro search requires a bound account"))?;
    let http = options.state.http_client().await;
    let version = kiro_provider::runtime_client_version(&options.state, provider_type).await;
    for attempt in 0..2 {
        let accounts = revalidate_execution_before_account_lease(
            &options.state,
            &options.execution,
            options.request_context.share_id.as_deref(),
            options.route.app(),
        )
        .await?;
        attempts.check_account(&accounts, account_id)?;
        let account = accounts
            .find_for_provider(provider_type, Some(account_id))
            .ok_or_else(|| ProxyError::bad_request("Kiro bound account is unavailable"))?;
        let prepared = kiro::prepare_mcp_request(account, query, &version)?;
        let url = match kiro_provider::api_base_override(&options.stored) {
            Some(base) => kiro_provider::url_with_base_override(&base, &prepared.url)?,
            None => prepared.url.clone(),
        };
        let bytes =
            Bytes::from(serde_json::to_vec(&prepared.body).map_err(ProxyError::bad_gateway)?);
        let headers = prepared
            .headers
            .into_iter()
            .map(|(name, value)| (name.to_string(), value))
            .collect::<Vec<_>>();
        let request = build_upstream_post_request(
            &http,
            &url,
            bytes,
            &HeaderMap::new(),
            &headers,
            options.execution.request_timeout(),
            false,
        )?;
        let mut response = request.send().await.map_err(ProxyError::upstream_request)?;
        let status = response.status();
        let response_headers = response.headers().clone();
        let (bytes, memory) = read_response_body_limited_with_memory(
            &mut response,
            512 * 1024,
            options.request_memory.as_ref(),
        )
        .await
        .map_err(|error| error.into_proxy_error())?;
        let decoded = decode_response_body_with_memory(
            &response_headers,
            bytes,
            memory,
            512 * 1024,
            options.request_memory.as_ref(),
        )?;
        if (status == StatusCode::UNAUTHORIZED
            || (status == StatusCode::FORBIDDEN
                && crate::domain::providers::kiro::rejected_bearer(&decoded.body)))
            && attempt == 0
            && !crate::domain::providers::kiro::is_api_key(account)
            && account
                .refresh_token
                .as_deref()
                .is_some_and(|token| !token.is_empty())
            && attempts.recovery_available()
        {
            attempts.recovery_used.store(true, Ordering::SeqCst);
            drop(response);
            attempts.check_account(&options.state.accounts_snapshot().await, account_id)?;
            options
                .state
                .refresh_rejected_kiro_credential(
                    account_id,
                    generation,
                    accounts
                        .account_incarnation(account_id)
                        .ok_or_else(|| ProxyError::conflict("Kiro account instance missing"))?,
                    account.token_refresh_generation,
                )
                .await
                .map_err(managed_account_refresh_error_to_proxy_error)?;
            continue;
        }
        if !status.is_success() {
            maybe_mark_upstream_rate_limited(
                &options.state,
                &options.execution,
                status,
                &response_headers,
                &decoded.body,
                None,
                None,
            )
            .await;
            record_provider_outcome(
                &options.state,
                &options.stored,
                ProviderOutcome::from_status(status.as_u16()),
            )
            .await;
            return Err(kiro::errors::failure(
                status,
                &response_headers,
                &decoded.body,
            ));
        }
        let current = revalidate_execution_before_account_lease(
            &options.state,
            &options.execution,
            options.request_context.share_id.as_deref(),
            options.route.app(),
        )
        .await?;
        attempts.check_account(&current, account_id)?;
        let memory = options
            .request_memory
            .as_ref()
            .map(|budget| {
                budget.reserve(
                    RequestMemoryComponent::SemanticPrelude,
                    decoded.body.len().saturating_mul(4),
                )
            })
            .transpose()
            .map_err(|error| error.into_proxy_error())?;
        let content = kiro::client_features::search_results(&decoded.body, &prepared.id)?;
        return Ok(KiroSearchResult {
            content,
            _memory: memory,
        });
    }
    Err(ProxyError::bad_gateway("Kiro search authentication failed"))
}

fn render_kiro_client_feature_json(
    options: &ClaudeKiroForwardOptions,
    adapter: adapters::GenericForwardingAdapter,
    runtime: &adapters::AdapterRequest,
    operation: kiro::client_features::Operation,
    message: KiroFeatureMessage,
) -> Result<Bytes, ProxyError> {
    let KiroFeatureMessage {
        value: message,
        _memory: _message_memory,
    } = message;
    let output_memory = options
        .request_memory
        .as_ref()
        .map(|budget| {
            budget.reserve(
                RequestMemoryComponent::NormalizedEvent,
                retained_json_bytes(&message).saturating_mul(4),
            )
        })
        .transpose()
        .map_err(|error| error.into_proxy_error())?;
    let bytes = Bytes::from(serde_json::to_vec(&message).map_err(ProxyError::bad_gateway)?);
    if matches!(operation, kiro::client_features::Operation::Compact) {
        return retain_kiro_feature_output(bytes, output_memory);
    }
    let bytes =
        adapter.transform_response_for_request(bytes, &options.stored, options.route, runtime)?;
    retain_kiro_feature_output(bytes, output_memory)
}

fn render_kiro_client_feature_stream(
    options: &ClaudeKiroForwardOptions,
    transform: &mut super::stream_transforms::StreamEventTransformer,
    operation: kiro::client_features::Operation,
    message: KiroFeatureMessage,
    emitted: usize,
) -> Result<Bytes, ProxyError> {
    let KiroFeatureMessage {
        value: message,
        _memory: _message_memory,
    } = message;
    let output_memory = options
        .request_memory
        .as_ref()
        .map(|budget| {
            budget.reserve(
                RequestMemoryComponent::NormalizedEvent,
                retained_json_bytes(&message).saturating_mul(4),
            )
        })
        .transpose()
        .map_err(|error| error.into_proxy_error())?;
    if matches!(operation, kiro::client_features::Operation::Compact) {
        let response = message;
        let mut bytes = Vec::new();
        let mut sequence = 0;
        let mut event = |name: &str, mut data: Value| {
            data["type"] = json!(name);
            data["sequence_number"] = json!(sequence);
            sequence += 1;
            bytes.extend_from_slice(format!("event: {name}\ndata: {data}\n\n").as_bytes());
        };
        event(
            "response.created",
            json!({"response":{"id":response["id"],"object":"response","model":response["model"],"created_at":response["created_at"],"status":"in_progress","output":[]}}),
        );
        if let Some(item) = response["output"].get(0) {
            event(
                "response.output_item.added",
                json!({"output_index":0,"item":item}),
            );
            event(
                "response.output_item.done",
                json!({"output_index":0,"item":item}),
            );
        }
        let terminal = format!(
            "response.{}",
            response["status"].as_str().expect("compaction status")
        );
        event(&terminal, json!({"response":response}));
        return retain_kiro_feature_output(Bytes::from(bytes), output_memory);
    }
    let blocks = message["content"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let remaining = blocks
        .get(emitted..)
        .ok_or_else(|| ProxyError::bad_gateway("Kiro search content ordering changed"))?;
    let mut bytes = transform.push(kiro::client_features::message_sse(
        &message, remaining, emitted, true,
    ))?;
    bytes = join_bytes(bytes, transform.finish()?);
    retain_kiro_feature_output(bytes, output_memory)
}
