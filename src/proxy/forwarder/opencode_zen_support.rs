// Dedicated Zen driver. Reuse shared protocol bridges, quota evidence and
// lifecycle settlement; no external repository is a runtime input.
struct OpencodeZenForwardOptions {
    state: ServerState,
    execution: ProviderExecution,
    stored: StoredProvider,
    route: ProxyRoute,
    body: Bytes,
    request_context: UsageLogContext,
    account_in_flight_guard: Option<AccountInFlightGuard>,
    share_invocation_guard: Option<ShareInFlightGuard>,
    started: Instant,
    timing: TimingSlot,
    request_memory: Option<RequestMemoryBudget>,
}

async fn forward_opencode_zen(options: OpencodeZenForwardOptions) -> Result<Response, ProxyError> {
    #[cfg(test)]
    if let Some(origin) = options
        .execution
        .plan
        .driver_options
        .get("testZenOrigin")
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        return forward_opencode_zen_at(options, &origin).await;
    }
    forward_opencode_zen_at(options, super::opencode_zen::ORIGIN).await
}

// Only the fixed-origin wrapper is called by production routing. Tests pass a
// loopback origin directly; no Provider setting can override the endpoint.
async fn forward_opencode_zen_at(
    options: OpencodeZenForwardOptions,
    origin: &str,
) -> Result<Response, ProxyError> {
    let state = options.state.clone();
    let stored = options.stored.clone();
    let mut context = options.request_context.clone();
    let started = options.started;
    let mut logged = false;
    let mut selected = UsageModelMetadata::default();
    let mut observation = super::opencode_zen::observations::Trace::default();
    let result = forward_opencode_zen_inner(
        options,
        origin,
        &mut logged,
        &mut selected,
        &mut observation,
    )
    .await;
    if let Err(error) = &result {
        observation.fail(error);
        if let Some(id) = &context.request_id {
            zen_audit_rejection(&state, id, error);
        }
    }
    if !logged {
        if let Err(error) = &result {
            context.usage_state = Some(UsageState::NotApplicable);
            context.stream_status = Some(
                if error.status.is_client_error() {
                    "client_error"
                } else {
                    "failed"
                }
                .into(),
            );
            context.failure_kind = Some("zen_preflight_rejected".into());
            context.error_message = Some(error.client_message().to_string());
            log_usage(
                &state,
                &stored,
                error.status.as_u16(),
                started.elapsed().as_millis(),
                selected,
                TokenUsage::default(),
                context,
            )
            .await;
        }
    }
    result
}

async fn forward_opencode_zen_inner(
    options: OpencodeZenForwardOptions,
    origin: &str,
    logged: &mut bool,
    selected: &mut UsageModelMetadata,
    observation: &mut super::opencode_zen::observations::Trace,
) -> Result<Response, ProxyError> {
    use super::opencode_zen as zen;
    let OpencodeZenForwardOptions {
        state,
        execution,
        stored,
        route,
        body,
        mut request_context,
        account_in_flight_guard,
        share_invocation_guard,
        started,
        timing,
        request_memory,
    } = options;
    let total_deadline = tokio::time::Instant::from_std(started) + execution.request_timeout();
    let first_deadline = total_deadline.min(
        tokio::time::Instant::from_std(started)
            + execution
                .stream_first_byte_timeout()
                .unwrap_or(Duration::from_secs(60)),
    );
    if tokio::time::Instant::now() >= total_deadline {
        return Err(ProxyError {
            status: StatusCode::GATEWAY_TIMEOUT,
            message: "OpenCode Zen request deadline exceeded".into(),
        });
    }
    if !matches!(
        route,
        ProxyRoute::ClaudeMessages | ProxyRoute::CodexChatCompletions | ProxyRoute::CodexResponses
    ) {
        return Err(ProxyError::bad_request(
            "OpenCode Zen supports Messages, Chat and Responses only",
        ));
    }
    let budget = request_memory
        .unwrap_or_else(|| RequestMemoryBudget::new(state.request_body_limits.memory_budget_bytes));
    let _input_memory = budget
        .reserve(
            RequestMemoryComponent::NormalizedBody,
            super::request_memory::json_parse_working_bytes(&body).saturating_mul(3),
        )
        .map_err(|e| e.into_proxy_error())?;
    let mut routed = super::adapters::AdapterRequest {
        body,
        ..Default::default()
    };
    execution.enforce_model_policy(&mut routed)?;
    let fixed_model = (matches!(
        route,
        ProxyRoute::CodexResponses | ProxyRoute::ClaudeMessages
    ) && matches!(
        execution.plan.model_policy,
        crate::domain::providers::runtime::RuntimeModelPolicy::Single { .. }
    ))
    .then_some(zen::FixedModel {
        requested_model: routed.requested_model.as_deref(),
    });
    let mut requested: Value = serde_json::from_slice(&routed.body)
        .map_err(|_| ProxyError::bad_request("OpenCode Zen request must be a JSON object"))?;
    let map = requested
        .as_object_mut()
        .ok_or_else(|| ProxyError::bad_request("OpenCode Zen request must be a JSON object"))?;
    map.entry("stream")
        .or_insert(Value::Bool(request_context.is_streaming));
    if !requested["stream"].is_boolean() {
        return Err(ProxyError::bad_request("stream must be a boolean"));
    }
    let model = requested["model"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ProxyError::bad_request("OpenCode Zen model is required; select a current free model or configure a fixed upstream model"))?
        .to_string();
    *observation =
        zen::observations::Trace::start(&state, &request_context, &execution, route, &model);
    *selected = routed_model_metadata(
        routed.requested_model.as_deref().unwrap_or(&model),
        zen::base_model_id(&model),
        None,
        "opencode_zen.selected",
    );
    // Reject unsupported Responses resource semantics rather than silently
    // dropping history or promising persistence that this driver cannot provide.
    if codex_continuation::has_parent(&requested)? {
        return Err(ProxyError::codex_parent_unavailable());
    }
    if requested.get("store") == Some(&Value::Bool(true)) {
        return Err(ProxyError::bad_request(
            "OpenCode Zen requires explicit history and store=false",
        ));
    }
    let images = zen::validate_source_request(&requested)?;
    if zen::tool_choice_rejected(&requested) {
        return Err(ProxyError {
            status: http::StatusCode::FORBIDDEN,
            message: "OpenCode Zen rejects tool_choice none".into(),
        });
    }
    let client = state.http_client().await;
    let remaining = first_deadline.saturating_duration_since(tokio::time::Instant::now());
    let catalog_deadline = first_deadline - (remaining / 5).min(Duration::from_secs(2));
    let catalog = tokio::time::timeout_at(
        catalog_deadline,
        zen::refresh_model_catalog(&client, &state.config_dir, false),
    )
    .await
    .map_err(|_| ProxyError {
        status: StatusCode::GATEWAY_TIMEOUT,
        message: "OpenCode Zen catalog deadline exceeded".into(),
    })?
    .map_err(|_| zen::catalog_unavailable())?;
    let admitted = catalog.admit(&model).map_err(|error| {
        if catalog.stale {
            zen::catalog_unavailable()
        } else {
            ProxyError::bad_request(error)
        }
    })?;
    if request_context.is_health_check && PROVIDER_TEST_MODEL.try_with(|_| ()).is_ok() {
        zen::fit_probe_limit(&mut requested, admitted.max_output_tokens, &images)?;
    }
    let mut prepared = zen::prepare_validated(&requested, route, &admitted, fixed_model, &images)?;
    let include_usage = requested
        .pointer("/stream_options/include_usage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    drop(requested);
    request_context.requested_reasoning_effort = prepared.adaptations.requested_effort.take();
    request_context.effective_reasoning_effort = prepared.adaptations.effective_effort.take();
    ensure_share_model_available(
        &state,
        &execution,
        request_context.share_id.as_deref(),
        Some(zen::base_model_id(&model)),
    )
    .await?;
    // Provision/verify before marking a generation sent or reserving its USD
    // attempt. A runtime download failure is a preflight failure.
    #[cfg(test)]
    let loopback = origin.starts_with("http://127.0.0.1:") || origin.starts_with("http://[::1]:");
    #[cfg(not(test))]
    let loopback = false;
    let runtime_started = Instant::now();
    let runtime = if loopback {
        Ok(())
    } else {
        zen::runtime::ensure(&state.config_dir, first_deadline)
            .await
            .map(|_| ())
    };
    let wire = prepared.wire;
    let stages = zen::evidence::Stages {
        wire: Some(wire),
        runtime_ms: Some(runtime_started.elapsed().as_millis() as u64),
        ..Default::default()
    };
    observation.measure(stages);
    runtime?;
    let mut invocation = zen::evidence::Invocation {
        stages,
        model: model.clone(),
        catalog_at_ms: catalog.fetched_at_ms,
        endpoint: admitted.endpoint,
        probe: request_context.is_health_check,
        public: origin == zen::ORIGIN,
        result: Default::default(),
    };
    let receipt = invocation.result.clone();
    observe_provider_test_model(&model);
    let mut output = zen::evidence::Output::default();
    let tool_context = std::mem::take(&mut prepared.response_tools);
    let metadata = routed_model_metadata(
        routed.requested_model.as_deref().unwrap_or(&model),
        zen::base_model_id(&model),
        None,
        routed
            .actual_model_source
            .as_deref()
            .unwrap_or("opencode_zen.request"),
    );
    request_context.is_streaming = prepared.stream;
    request_context.usage_state = Some(UsageState::Pending);
    request_context.stream_status = prepared.stream.then(|| "pending".to_string());
    let payload_memory = budget
        .reserve(
            RequestMemoryComponent::NormalizedBody,
            prepared
                .body
                .len()
                .saturating_mul(2)
                .saturating_add(128 * 1024),
        )
        .map_err(|error| error.into_proxy_error())?;
    // The pending write can finish after a cancelled probe drops log_usage.
    // Arm cancellation first. Both writes use the same ID and persistence gate.
    let mut guard = ShareStreamInterruptGuard {
        armed: true,
        state: state.clone(),
        stored: stored.clone(),
        request_id: request_context
            .request_id
            .get_or_insert_with(crate::domain::sharing::quota_cycle::opaque_id)
            .clone(),
        status_code: 200,
        started,
        first_token_ms: None,
        usage: StreamUsageAccumulator::new(wire.semantics()),
    };
    let request_id = log_usage(
        &state,
        &stored,
        200,
        started.elapsed().as_millis(),
        metadata,
        TokenUsage::default(),
        request_context.clone(),
    )
    .await;
    *logged = true;
    let adaptation = match prepared.adaptations.omitted_search {
        Some(zen::OmittedSearch::Cached) => Some("cached_search_unavailable"),
        Some(zen::OmittedSearch::FullAccess) => Some("live_search_unavailable"),
        None if prepared.adaptations.omitted_updates => Some("native_updates_unavailable"),
        None if prepared.adaptations.adaptive => Some("adaptive_effort"),
        None => None,
    };
    if let Some(reason) = adaptation {
        let mut event = AuditEvent::new("inference.controls.adapted");
        event.request_id = Some(request_id.clone());
        event.app = Some(stored.app.as_str().to_owned());
        event.provider_type = Some(stored.provider_type.as_str().to_owned());
        event.outcome = Some(reason.to_owned());
        state.emit_audit_event_best_effort(event);
    }
    if prepared.adaptations.defaulted_verbosity
        || prepared.adaptations.omitted_plain_reasoning != 0
        || adaptation.is_some()
    {
        tracing::debug!(
            %request_id,
            verbosity = ?prepared.adaptations.defaulted_verbosity.then_some("upstream_default"),
            history = ?(prepared.adaptations.omitted_plain_reasoning != 0).then_some("chat_reasoning_replay_unavailable"),
            omitted_reasoning_items = prepared.adaptations.omitted_plain_reasoning,
            adaptation,
            "adapted OpenCode Zen fixed-model controls"
        );
    }
    // Preserve one request identity. Each attempt owns its own evidence; the
    // public aggregate log carries a separate current-generation observation.
    let series = Arc::new(tokio::sync::Mutex::new(
        super::value_metering::ValueAttemptSeries::default(),
    ));
    let _owner = timing.owner_guard();

    if let Some(t) = timing.get() {
        budget.set_timing(t);
    }
    let probe_session = format!("probe:{}:{}", zen::WIRE_PROFILE, zen::base_model_id(&model));
    let conversation = if request_context.is_health_check {
        probe_session.as_str()
    } else {
        request_context.session_id.as_deref().unwrap_or(&request_id)
    };
    let seed = serde_json::to_string(&(
        zen::WIRE_PROFILE,
        stored.app.as_str(),
        stored.provider.id.as_str(),
        execution.plan.runtime_fingerprint.as_str(),
        request_context.share_id.as_deref(),
        request_context.user_email.as_deref(),
        conversation,
    ))
    .map_err(|_| ProxyError::bad_request("invalid Zen conversation scope"))?;
    let session = zen::session_for_conversation(&seed);
    let queued = Instant::now();
    let lane = zen::acquire_lane(origin, &model, prepared.lane_profile, first_deadline).await;
    invocation.stages.queue_ms = Some(queued.elapsed().as_millis() as u64);
    observation.measure(invocation.stages);
    let lane = match lane {
        Ok(lane) => lane,
        Err(error) => {
            finish_qoder_stream_failure(&mut guard, route, &error).await;
            return Err(error);
        }
    };
    let generation = |profile| zen::errors::Generation {
        plain_reasoning: admitted.extra_plain_reasoning(),
        origin: origin.to_owned(),
        model: model.clone(),
        profile,
        request_id: request_id.clone(),
    };
    let result = async {
        if tokio::time::Instant::now() >= first_deadline {
            return Err(ProxyError {
                status: StatusCode::GATEWAY_TIMEOUT,
                message: "OpenCode Zen first-byte deadline exceeded before generation".into(),
            });
        }
        admitted.ensure_current(&model)?;
        images.authorize(&model, Some(&admitted))?;
        series
            .lock()
            .await
            .begin(
                &state,
                &request_context,
                zen::base_model_id(&model),
                &prepared.body,
                &execution.plan.runtime_fingerprint,
            )
            .await?;
        permit_market_generation(
            &state,
            &execution,
            MarketWire::Zen,
            Some(zen::base_model_id(&model)),
        )
        .await?;
        admitted.ensure_current(&model)?;
        images.authorize(&model, Some(&admitted))?;
        series.lock().await.sent();
        observation.sending();
        let sent_at = Instant::now();
        let mut response = zen_post(
            origin,
            &client,
            &state.config_dir,
            total_deadline,
            &prepared,
            &session,
            first_deadline,
            timing.get().as_ref(),
        )
        .await?;
        invocation.stages.headers_ms = Some(sent_at.elapsed().as_millis() as u64);
        observation.measure(invocation.stages);
        observation.response(response.status().as_u16());
        state.enrich_audit_request(
            &request_id,
            AuditRequestDetails {
                upstream_status: Some(response.status().as_u16()),
                ..Default::default()
            },
        );
        if !response.status().is_success() {
            if response.status() == StatusCode::UNAUTHORIZED {
                series.lock().await.auth_rejected().await;
            }
            let failure = zen_http_error(&mut response, total_deadline).await;
            zen::observe_lane_error(
                origin,
                &model,
                prepared.lane_profile,
                failure.scope,
                &request_id,
                &failure.error,
            );
            return Err(failure.error);
        }
        if prepared.stream {
            return Ok((Some(response), None, false));
        }
        let document = zen_read_document(
            response,
            generation(prepared.lane_profile),
            &stored,
            route,
            &prepared,
            &budget,
            &execution,
            started,
            total_deadline,
            timing.get(),
            &mut guard.usage,
            &mut guard.first_token_ms,
            None,
        )
        .await;
        zen_observe_generation(&series, &guard.usage.snapshot(), &model).await?;
        let (mut payload, mut document_memory) = document?;
        zen_validate_json(&payload, wire)?;
        zen::validate_client_tools(&payload, &prepared.client_tool_names)?;
        if let Some(t) = timing.get() {
            match wire {
                zen::ZenWire::Chat => t.observe_chat_document(&payload),
                zen::ZenWire::Messages => t.observe_anthropic_value(&payload),
                zen::ZenWire::Responses => t.observe_responses_document(
                    &payload,
                    &super::response_semantics::classify_value(&payload),
                ),
            }
        }
        if !invocation.probe
            && !crate::state::token_market::active()
            && wire == zen::ZenWire::Chat
            && guard.usage.snapshot().response_model.model.as_deref()
                == Some(zen::base_model_id(&model))
            && !guard.usage.snapshot().response_model.conflict
        {
            if let Some(kind) = zen::continuation_kind(&payload) {
                if let Some(continuation) = zen::prepare_continuation(
                    &mut prepared,
                    &admitted,
                    kind,
                    &payload,
                    total_deadline,
                ) {
                    let continuation_result = async {
                        zen::check_lane(origin, &model, continuation.lane_profile)?;
                        admitted.ensure_current(&model)?;
                        series
                            .lock()
                            .await
                            .begin(
                                &state,
                                &request_context,
                                zen::base_model_id(&model),
                                &continuation.body,
                                &execution.plan.runtime_fingerprint,
                            )
                            .await?;
                        state
                            .update_usage_log(&request_id, |log| {
                                log.attempt_count = 2;
                                log.value_generation_usage = Some(TokenUsage::default());
                                log.reset_router_sync_state();
                            })
                            .await
                            .map_err(|_| {
                                ProxyError::bad_gateway(
                                    "OpenCode Zen continuation evidence could not be persisted",
                                )
                            })?
                            .ok_or_else(|| {
                                ProxyError::bad_gateway(
                                    "OpenCode Zen request log disappeared before continuation",
                                )
                            })?;
                        admitted.ensure_current(&model)?;
                        series.lock().await.sent();
                        invocation.stages.headers_ms = None;
                        observation.measure(invocation.stages);
                        observation.sending();
                        let continuation_started = Instant::now();
                        if let Some(t) = timing.begin_for_driver(
                            stored.provider_type,
                            execution.plan.driver_id.as_str(),
                            forward_timing_surface(route, None),
                            continuation_started,
                        ) {
                            budget.set_timing(t);
                        }
                        // Once a second generation starts, its failure is explicit;
                        // the public log still preserves first-generation usage.
                        let sent_at = Instant::now();
                        let mut response = zen_post(
                            origin,
                            &client,
                            &state.config_dir,
                            total_deadline,
                            &continuation,
                            &session,
                            total_deadline.min(
                                tokio::time::Instant::from_std(continuation_started)
                                    + execution
                                        .stream_first_byte_timeout()
                                        .unwrap_or(Duration::from_secs(60)),
                            ),
                            timing.get().as_ref(),
                        )
                        .await?;
                        invocation.stages.headers_ms = Some(sent_at.elapsed().as_millis() as u64);
                        observation.measure(invocation.stages);
                        observation.response(response.status().as_u16());
                        state.enrich_audit_request(
                            &request_id,
                            AuditRequestDetails {
                                upstream_status: Some(response.status().as_u16()),
                                ..Default::default()
                            },
                        );
                        if !response.status().is_success() {
                            if response.status() == StatusCode::UNAUTHORIZED {
                                series.lock().await.auth_rejected().await;
                            }
                            let failure = zen_http_error(&mut response, total_deadline).await;
                            zen::observe_lane_error(
                                origin,
                                &model,
                                continuation.lane_profile,
                                failure.scope,
                                &request_id,
                                &failure.error,
                            );
                            return Err(failure.error);
                        }
                        let mut observer = StreamUsageAccumulator::new(wire.semantics());
                        let document = zen_read_document(
                            response,
                            generation(continuation.lane_profile),
                            &stored,
                            ProxyRoute::CodexChatCompletions,
                            &continuation,
                            &budget,
                            &execution,
                            continuation_started,
                            total_deadline,
                            timing.get(),
                            &mut observer,
                            &mut None,
                            Some(&mut payload["usage"]),
                        )
                        .await;
                        let second = observer.finish_with_status();
                        let first = guard.usage.snapshot();
                        let mut merged = second.clone();
                        let first_model = &first.response_model;
                        if merged.response_model.model.is_none() {
                            merged.response_model.model = first_model.model.clone();
                        } else if merged.response_model.model != first_model.model {
                            merged.response_model.conflict = true;
                        }
                        merged.response_model.service_tier_conflict |= first_model
                            .service_tier_conflict
                            || first_model
                                .service_tier
                                .as_ref()
                                .zip(merged.response_model.service_tier.as_ref())
                                .is_some_and(|(a, b)| a != b);
                        if merged.response_model.service_tier.is_none() {
                            merged.response_model.service_tier = first_model.service_tier.clone()
                        }
                        merged.usage = zen_add_usage(first.usage, second.usage);
                        merged.parse_error |= first.parse_error;
                        merged.streamed_text_bytes = merged
                            .streamed_text_bytes
                            .saturating_add(first.streamed_text_bytes);
                        guard.usage.replace_observation(merged);
                        zen_observe_generation(&series, &second, &model).await?;
                        state
                            .update_usage_log(&request_id, |log| {
                                log.value_generation_usage = Some(second.usage);
                                log.reset_router_sync_state();
                            })
                            .await
                            .map_err(|_| {
                                ProxyError::bad_gateway(
                                    "OpenCode Zen generation evidence could not be persisted",
                                )
                            })?
                            .ok_or_else(|| {
                                ProxyError::bad_gateway(
                                    "OpenCode Zen request log disappeared during continuation",
                                )
                            })?;
                        let (mut continued, memory) = document?;
                        zen_validate_json(&continued, wire)?;
                        if !zen::evidence::matches_model(&second, &model)
                            || second.parse_error
                            || second.response_model.service_tier_conflict
                            || second
                                .usage
                                .output_tokens
                                .zip(continuation.output_limit)
                                .is_some_and(|(used, limit)| used > limit)
                        {
                            return Err(ProxyError::bad_gateway(
                                "OpenCode Zen continuation model or usage mismatch",
                            ));
                        }
                        zen::validate_client_tools(&continued, &continuation.client_tool_names)?;
                        zen_merge_continuation(&payload, &mut continued, kind)?;
                        std::mem::swap(&mut continued["usage"], &mut payload["usage"]);
                        Ok::<_, ProxyError>((continued, memory))
                    }
                    .await;
                    match continuation_result {
                        Ok((continued, memory)) => {
                            payload = continued;
                            document_memory = memory;
                        }
                        Err(error) => {
                            update_terminal_usage_error(&state, &request_id, error.message.clone())
                                .await;
                            // Preserve a valid first segment. A reasoning-only
                            // cut has no valid answer envelope to return.
                            if kind != zen::ContinuationKind::MaxTokens
                                || zen_validate_json(&payload, wire).is_err()
                            {
                                return Err(error);
                            }
                        }
                    }

                    // A retained first segment or newly joined answer can be larger than
                    // the last generation alone. Keep its conversion workspace until encoding.
                    document_memory
                        .resize(document_memory.bytes().max(
                            super::request_memory::retained_json_bytes(&payload).saturating_mul(4),
                        ))
                        .map_err(|e| e.into_proxy_error())?;
                }
            }
        }
        zen_validate_json(&payload, wire)?;
        let incomplete = zen_json_incomplete(&payload, wire);
        output.observe(wire, &payload);
        if !incomplete && !output.present() {
            return Err(output.empty_error());
        }
        if prepared.adaptations.omitted_updates {
            zen::omit_chat_reasoning(&mut payload, "message");
        }
        zen::restore_tool_names(&mut payload, &prepared.rename);
        let converted = zen::convert_response(&payload, wire, route, &tool_context)?;
        let encoded = serde_json::to_vec(&converted)
            .map_err(|_| ProxyError::bad_gateway("OpenCode Zen response encoding failed"))?;
        let bytes = budget
            .retain_bytes(
                RequestMemoryComponent::NormalizedEvent,
                Bytes::from(encoded),
            )
            .map_err(|e| e.into_proxy_error())?;
        Ok((None, Some(bytes), incomplete))
    }
    .await;
    let (upstream, json, incomplete) = match result {
        Ok(value) => value,
        Err(error) => {
            invocation.stages.total_ms = Some(started.elapsed().as_millis() as u64);
            observation.measure(invocation.stages);
            observation.progress(guard.first_token_ms);
            finish_qoder_stream_failure(&mut guard, route, &error).await;
            if let Some(t) = timing.get() {
                t.observe_terminal(TimingResult::Failed);
            }
            return Err(error);
        }
    };
    if let Some(json) = json {
        invocation.stages.total_ms = Some(started.elapsed().as_millis() as u64);
        invocation.stages.first_output_ms = invocation.stages.total_ms;
        observation.measure(invocation.stages);
        observation.complete(
            &guard.usage.snapshot(),
            &model,
            output,
            incomplete,
            guard.first_token_ms,
        );
        invocation
            .completed(
                &state,
                &execution,
                &guard.usage.snapshot(),
                output,
                incomplete,
                guard.first_token_ms,
            )
            .await;
        finish_translated_stream(&mut guard, Default::default()).await;
        if incomplete {
            state
                .update_usage_log(&request_id, |log| {
                    log.stream_status = Some("incomplete".into());
                    log.reset_router_sync_state();
                })
                .await
                .ok();
        }
        if let Some(t) = timing.get() {
            t.observe_terminal(if incomplete {
                TimingResult::Incomplete
            } else {
                TimingResult::Complete
            });
        }
        return Ok(super::value_metering::series_response(
            Response::builder()
                .extension(receipt)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(json))
                .map_err(|e| ProxyError::bad_gateway(e.to_string()))?,
            series,
        ));
    }
    let upstream =
        upstream.ok_or_else(|| ProxyError::bad_gateway("OpenCode Zen missing stream"))?;
    let mut decoder = zen::ZenStream::new(
        &stored,
        route,
        wire,
        prepared.rename,
        tool_context,
        include_usage,
        timing.get(),
    )
    .with_response(upstream.headers(), generation(prepared.lane_profile))
    .without_native_updates(prepared.adaptations.omitted_updates)
    .with_client_tools(prepared.client_tool_names)
    .with_codex_exec(prepared.codex_exec_tool);
    let retained = match budget.reserve(
        RequestMemoryComponent::StreamRetainedState,
        decoder.retained_bytes(),
    ) {
        Ok(memory) => memory,
        Err(error) => {
            let error = error.into_proxy_error();
            finish_qoder_stream_failure(&mut guard, route, &error).await;
            return Err(error);
        }
    };
    let mut upstream = upstream.bytes_stream();
    // The guard is captured before the generator's first poll: even an unread
    // response settles cancellation and releases in-flight ownership.
    let mut observation = std::mem::take(observation);
    let stream = async_stream::stream! {
        let _owner = _owner;
        let _payload_memory = payload_memory;
        let _account = account_in_flight_guard;
        let _share = share_invocation_guard;
        let _lane = lane;
        let _series = series.clone();
        let mut emitted = false;
        let mut idle_deadline = tokio::time::Instant::now() + execution.stream_idle_timeout().unwrap_or(Duration::from_secs(60));
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(15), Duration::from_secs(15));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let deadline = if decoder.semantic { total_deadline } else { total_deadline.min(first_deadline) };
            let read = if let Some(error) = decoder.take_deferred_error() {
                Ok(Some(Err(error)))
            } else { tokio::select! {
                result = tokio::time::timeout_at(deadline.min(idle_deadline), upstream.next()) => result,
                _ = heartbeat.tick(), if emitted => {
                    let handoff = tokio::time::Instant::now();
                    yield Ok::<Bytes, ProxyError>(Bytes::from_static(b": keepalive\n\n"));
                    idle_deadline += handoff.elapsed();
                    continue;
                }
            }};
            let result = match read {
                Ok(Some(Ok(chunk))) => {
                    idle_deadline = tokio::time::Instant::now() + execution.stream_idle_timeout().unwrap_or(Duration::from_secs(60));
                    let memory = budget.reserve(RequestMemoryComponent::TransportPending, chunk.len()).map_err(|e| e.into_proxy_error());
                    match memory {
                        Err(error) => Err(error),
                        Ok(_memory) => {
                            retained.resize(decoder.retained_bytes().saturating_add(guard.usage.retained_bytes()).saturating_add(decoder.working_bytes(&chunk)))
                                .map_err(|e| e.into_proxy_error()).and_then(|_| {
                                    decoder.push_observed(&chunk, Some(&mut guard.usage)).map(|bytes| (bytes, false))
                                })
                        }
                    }
                }
                Ok(None) => budget.reserve(RequestMemoryComponent::TransportPending,decoder.json_workspace())
                    .map_err(|e|e.into_proxy_error()).and_then(|_json|{
                        let prefix=decoder.finish_json(&mut guard.usage)?;
                        let tail=decoder.finish()?;
                        Ok((if prefix.is_empty(){tail}else{Bytes::from([prefix.as_ref(),tail.as_ref()].concat())},true))
                    }),
                Ok(Some(Err(error))) => Err(error),
                Err(_) => Err(ProxyError { status: StatusCode::GATEWAY_TIMEOUT, message: "OpenCode Zen stream deadline exceeded".to_string() }),
            };
            let result = match result {
                Ok((bytes, done)) => retained.resize(decoder.retained_bytes().saturating_add(guard.usage.retained_bytes())).map_err(|e| e.into_proxy_error()).and_then(|_| {
                    budget.retain_bytes(RequestMemoryComponent::NormalizedEvent, bytes).map(|bytes| (bytes, done)).map_err(|e| e.into_proxy_error())
                }),
                Err(error) => Err(error),
            };
            if decoder.semantic && guard.first_token_ms.is_none() {
                guard.first_token_ms = Some(started.elapsed().as_millis());
                observation.progress(guard.first_token_ms);
            }
            // One transport chunk can contain both metered events and a later failure.
            let result = zen_observe_generation(&_series, &guard.usage.snapshot(), &model).await.and(result);
            match result {
                Err(error) => {
                    if let Some(t) = timing.get() { t.observe_terminal(TimingResult::Failed); }
                    invocation.stages.total_ms=Some(started.elapsed().as_millis() as u64);
                    observation.measure(invocation.stages);
                    observation.fail(&error);
                    zen_audit_rejection(&state, &request_id, &error);
                    invocation.result.finish(Err(ProxyError{status:error.status,message:error.message.clone()}));
                    let error = match error.retry_after_seconds().filter(|_| emitted) {
                        Some(seconds) => ProxyError { status: error.status, message: format!("{}; Retry-After={seconds}", error.client_message()) },
                        None => error,
                    };
                    if emitted {
                        let code = if error.is_request_memory_exhausted() { "memory_capacity" }
                            else if error.status == StatusCode::GATEWAY_TIMEOUT { "timeout" }
                            else { "upstream_error" };
                        zen_record_stream_error(&state, &request_id, error.status, code);
                    }
                    let frame = finish_qoder_stream_failure(&mut guard, route, &error).await;
                    if !emitted { yield Err(error); }
                    else if let Some(frame) = frame { yield Ok(frame); }
                    return;
                }
                Ok((bytes, done)) => {
                    if !bytes.is_empty() && !emitted {
                        invocation.stages.first_output_ms=Some(started.elapsed().as_millis() as u64);
                        observation.measure(invocation.stages);
                    }
                    if done {
                        invocation.stages.total_ms=Some(started.elapsed().as_millis() as u64);
                        observation.measure(invocation.stages);
                        let outcome = decoder.chat_outcome();
                        let failure = outcome.failure;
                        if let Some(code) = failure {
                            observation.stream_error();
                            zen_record_stream_error(&state, &request_id, StatusCode::BAD_GATEWAY, chat_failure_stream_status(code));
                        } else {
                            observation.complete(&guard.usage.snapshot(),&model,decoder.output,decoder.incomplete,guard.first_token_ms);
                            invocation.completed(&state,&execution,&guard.usage.snapshot(),decoder.output,decoder.incomplete,guard.first_token_ms).await;
                        }
                        finish_translated_stream(&mut guard, outcome).await;
                        if decoder.incomplete && failure.is_none() {
                            state.update_usage_log(&request_id, |log| { log.stream_status = Some("incomplete".to_string()); log.reset_router_sync_state(); }).await.ok();
                        }
                        if let Some(t) = timing.get() { t.observe_terminal(if failure.is_some() { TimingResult::Failed } else if decoder.incomplete { TimingResult::Incomplete } else { TimingResult::Complete }); }
                    }
                    if !bytes.is_empty() {
                        let handoff = tokio::time::Instant::now();
                        emitted = true;
                        yield Ok(bytes);
                        idle_deadline += handoff.elapsed();
                    }
                    if done { return; }
                }
            }
        }
    };
    // An initial upstream error can still set the HTTP status and Retry-After.
    // Keep the validated first output and the same pull-driven stream/guards.
    let mut stream = Box::pin(stream);
    let first = stream.next().await.transpose()?;
    let stream = futures_util::stream::iter(first.map(Ok)).chain(stream);
    Response::builder()
        .extension(receipt)
        .header(CONTENT_TYPE, "text/event-stream")
        .header(CACHE_CONTROL, "no-cache, no-transform")
        .body(Body::from_stream(stream))
        .map_err(|e| ProxyError::bad_gateway(e.to_string()))
}

// A committed SSE failure has its own status. The upstream HTTP response
// may have been successful and must remain available for diagnosis.
fn zen_audit_rejection(state: &ServerState, id: &str, error: &ProxyError) {
    if let Some(rejection) = super::opencode_zen::errors::audit_rejection(error) {
        state.enrich_audit_request(
            id,
            AuditRequestDetails {
                rejection: Some(rejection),
                ..Default::default()
            },
        );
    }
}

fn zen_record_stream_error(
    state: &ServerState,
    request_id: &str,
    status: StatusCode,
    code: &'static str,
) {
    state.enrich_audit_request(
        request_id,
        AuditRequestDetails {
            stream_error: Some(crate::logging::AuditStreamError { status, code }),
            ..Default::default()
        },
    );
}

#[allow(clippy::too_many_arguments)]
async fn zen_post(
    origin: &str,
    _client: &reqwest::Client,
    config_dir: &std::path::Path,
    total_deadline: tokio::time::Instant,
    prepared: &super::opencode_zen::PreparedUpstream,
    session: &str,
    deadline: tokio::time::Instant,
    timing: Option<&ForwardTiming>,
) -> Result<super::opencode_zen::transport::ZenResponse, ProxyError> {
    if let Some(t) = timing {
        t.mark(Milestone::SendStarted);
    }
    #[cfg(test)]
    if origin.starts_with("http://127.0.0.1:") || origin.starts_with("http://[::1]:") {
        let mut request = _client
            .post(format!("{origin}{}", prepared.path))
            .body(prepared.body.clone());
        for (name, value) in super::opencode_zen::gateway_headers(session, true) {
            request = request.header(name, value);
        }
        let response = tokio::time::timeout_at(deadline, request.send())
            .await
            .map_err(|_| ProxyError {
                status: StatusCode::GATEWAY_TIMEOUT,
                message: "OpenCode Zen header deadline exceeded".into(),
            })?
            .map_err(|_| ProxyError::bad_gateway("OpenCode Zen upstream transport failed"))?;
        if let Some(t) = timing {
            t.mark(Milestone::Headers);
        }
        return Ok(super::opencode_zen::transport::ZenResponse::from_reqwest(
            response,
        ));
    }
    let executable = super::opencode_zen::runtime::ensure(config_dir, deadline).await?;
    let response = super::opencode_zen::transport::post(
        &executable,
        &format!("{origin}{}", prepared.path),
        &prepared.body,
        session,
        true,
        total_deadline,
        deadline,
    )
    .await?;
    if let Some(t) = timing {
        t.mark(Milestone::Headers);
    }
    Ok(response)
}

fn zen_validate_json(
    payload: &Value,
    wire: super::opencode_zen::ZenWire,
) -> Result<(), ProxyError> {
    super::opencode_zen::validate_json(payload, wire)
}

fn zen_merge_continuation(
    first: &Value,
    next: &mut Value,
    kind: super::opencode_zen::ContinuationKind,
) -> Result<(), ProxyError> {
    if next["model"] != first["model"]
        || !matches!(
            next.pointer("/choices/0/finish_reason")
                .and_then(Value::as_str),
            Some("stop" | "length")
        )
        || next
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        || next
            .pointer("/choices/0/message/function_call")
            .is_some_and(|v| !v.is_null())
    {
        return Err(ProxyError::bad_gateway(
            "OpenCode Zen continuation cannot be joined",
        ));
    }
    if next
        .pointer("/choices/0/message/tool_calls")
        .and_then(Value::as_array)
        .is_some_and(|calls| !calls.is_empty())
    {
        return Err(ProxyError::bad_gateway(
            "OpenCode Zen continuation unexpectedly called a tool",
        ));
    }
    if next
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .is_none_or(|text| text.trim().is_empty())
    {
        return Err(ProxyError::bad_gateway(
            "OpenCode Zen continuation produced no answer",
        ));
    }
    if kind == super::opencode_zen::ContinuationKind::MaxTokens {
        let prefix = first
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        let suffix = next
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or("");
        next["choices"][0]["message"]["content"] = Value::String(format!("{prefix}{suffix}"));
    }
    Ok(())
}

// SSE counters are cumulative within an attempt. Only different generations
// are added here. Keep the observed subset when a generation omitted a detail.
fn zen_add_chat_usage(target: &mut Value, other: &Value) {
    fn total(usage: &Value) -> Option<u64> {
        usage["total_tokens"].as_u64().or_else(|| {
            Some(
                usage["prompt_tokens"]
                    .as_u64()?
                    .saturating_add(usage["completion_tokens"].as_u64()?),
            )
        })
    }
    fn add(target: &mut Value, other: &Value) {
        if let Some(n) = other.as_u64() {
            *target = n.saturating_add(target.as_u64().unwrap_or(0)).into();
        } else if let Some(fields) = other.as_object() {
            if !target.is_object() {
                *target = json!({});
            }
            for (key, value) in fields {
                if value.is_object() || value.is_u64() {
                    add(&mut target[key], value);
                }
            }
        }
    }
    let combined_total = total(target)
        .zip(total(other))
        .map(|(a, b)| a.saturating_add(b));
    add(target, other);
    if let Some(n) = combined_total {
        target["total_tokens"] = n.into();
    } else if let Some(fields) = target.as_object_mut() {
        fields.remove("total_tokens");
    }
}

fn zen_add_usage(a: TokenUsage, b: TokenUsage) -> TokenUsage {
    fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
        match (a, b) {
            (None, None) => None,
            _ => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
        }
    }
    TokenUsage {
        raw_input_tokens: add(a.raw_input_tokens, b.raw_input_tokens),
        input_tokens: add(a.input_tokens, b.input_tokens),
        output_tokens: add(a.output_tokens, b.output_tokens),
        cache_read_tokens: add(a.cache_read_tokens, b.cache_read_tokens),
        cache_creation_tokens: add(a.cache_creation_tokens, b.cache_creation_tokens),
        cache_creation_details: match (a.cache_creation_details, b.cache_creation_details) {
            (Some(a), Some(b)) => a.checked_add(b),
            (None, None) => None,
            _ => None,
        },
        total_tokens: add(a.total_tokens, b.total_tokens),
        credit_usage: match (a.credit_usage, b.credit_usage) {
            (None, None) => None,
            _ => Some(a.credit_usage.unwrap_or(0.0) + b.credit_usage.unwrap_or(0.0)),
        },
    }
}

fn zen_json_incomplete(payload: &Value, wire: super::opencode_zen::ZenWire) -> bool {
    match wire {
        super::opencode_zen::ZenWire::Chat => payload
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "length" | "content_filter")),
        super::opencode_zen::ZenWire::Responses => payload["status"] == "incomplete",
        super::opencode_zen::ZenWire::Messages => {
            super::anthropic_semantics::incomplete_stop_reason(
                payload.get("stop_reason").and_then(Value::as_str),
            )
        }
    }
}

async fn zen_observe_generation(
    series: &Arc<tokio::sync::Mutex<super::value_metering::ValueAttemptSeries>>,
    observed: &super::streaming::StreamUsageResult,
    requested_model: &str,
) -> Result<(), ProxyError> {
    if observed.parse_error
        || observed.response_model.conflict
        || observed.response_model.service_tier_conflict
        || observed
            .response_model
            .model
            .as_deref()
            .is_none_or(|model| model != super::opencode_zen::base_model_id(requested_model))
    {
        // A missing/conflicting actual model is not proof of a cheaper result.
        return Ok(());
    }
    series
        .lock()
        .await
        .observe(observed.usage, observed.usage_estimated)
        .await
}

async fn zen_http_error(
    response: &mut super::opencode_zen::transport::ZenResponse,
    deadline: tokio::time::Instant,
) -> super::opencode_zen::errors::UpstreamFailure {
    let body = tokio::time::timeout_at(deadline, response.read_limited(16 * 1024))
        .await
        .ok()
        .and_then(Result::ok);
    super::opencode_zen::errors::http_failure(
        response.status(),
        response.headers(),
        body.as_deref(),
    )
}
