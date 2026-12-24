use super::*;
use prost::Message;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::domain::devin as protocol;
use crate::domain::providers::runtime::RuntimeModelPolicy;
use crate::domain::usage::value_pricing::{
    resource_request_plan, supports_value_text_runtime, ResourceUsageObserver, RiskEstimate,
    IMAGE_INPUT_ESTIMATE,
};
use crate::state::{DevinAccountVersion, PreparedDevinAccount};

use crate::proxy::devin::transport::Disposition;
use crate::proxy::devin::{request, response::DevinResponse, transport};
use crate::proxy::stream_transforms::StreamEventTransformer;

pub(super) struct DevinForwardOptions {
    pub state: ServerState,
    pub execution: ProviderExecution,
    pub stored: StoredProvider,
    pub route: ProxyRoute,
    pub body: Bytes,
    pub request_context: UsageLogContext,
    pub provider_test: bool,
    pub account_in_flight_guard: Option<AccountInFlightGuard>,
    pub share_invocation_guard: Option<ShareInFlightGuard>,
    pub memory: Option<RequestMemoryBudget>,
    pub started: Instant,
}

pub(super) async fn forward_devin(
    options: DevinForwardOptions,
    headers: &HeaderMap,
) -> Result<Response, ProxyError> {
    let ctx = &options.request_context;
    let capture = match (&ctx.request_id, &ctx.share_id, &ctx.user_email) {
        (Some(id), Some(share), Some(email)) if !ctx.is_health_check && !options.provider_test => {
            crate::debug_capture::begin(
                &options.state.config_dir,
                id,
                share,
                email,
                ctx.client.as_ref().map(|c| c.family.as_str()).unwrap_or(""),
                headers
                    .get("user-agent")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or(""),
            )
        }
        _ => Default::default(),
    };
    capture.input(&options.body);
    match forward_captured(options, headers, &capture).await {
        Ok(response) => Ok(capture.response(response)),
        Err(error) => {
            capture.event("status", json!(error.status.as_u16()));
            capture.incomplete("forward_failed");
            Err(error)
        }
    }
}

async fn forward_captured(
    options: DevinForwardOptions,
    headers: &HeaderMap,
    capture: &crate::debug_capture::Capture,
) -> Result<Response, ProxyError> {
    let inspected = transport::reserve(
        options.memory.as_ref(),
        RequestMemoryComponent::NormalizedBody,
        super::super::request_memory::json_parse_working_bytes(&options.body),
    )?;
    let mut source: Value = serde_json::from_slice(&options.body)
        .map_err(|_| ProxyError::bad_request("invalid Devin JSON request"))?;
    let (kind, account_id, generation) = options
        .execution
        .managed_account_identity_target()
        .filter(|(kind, _, _)| *kind == ProviderType::DevinOAuth)
        .ok_or_else(|| ProxyError::bad_request("Devin requires one explicitly bound Account"))?;
    if options.route == ProxyRoute::ClaudeCountTokens {
        if !source.get("messages").is_some_and(Value::is_array) {
            return Err(ProxyError::bad_request(
                "Devin count_tokens requires messages",
            ));
        }
        options
            .state
            .find_account_for_provider(kind, account_id)
            .await
            .filter(|account| account.auth_identity_generation == generation)
            .and_then(|account| protocol::account_session(&account))
            .ok_or_else(|| ProxyError::unauthorized("Devin Account requires authorization"))?;
        let mut response = axum::Json(json!({
            "input_tokens": options.body.len().div_ceil(4),
        }))
        .into_response();
        response.headers_mut().insert(
            "x-tokenswitch-token-count",
            HeaderValue::from_static("estimated"),
        );
        return Ok(response);
    }
    let account = options
        .state
        .prepare_devin_account(
            account_id,
            generation,
            options.execution.request_timeout(),
            false,
        )
        .await?;
    let scope = binding_scope(&options, &account);
    let continuation = continuation_scope(&options, &account, &scope).await;
    let mut normalized = request::normalize(&mut source, options.route)?;
    let input = &mut normalized.input;
    if capture.detailed() {
        capture.document("request-normalized", input.clone());
    }
    let mut resource_plan = resource_request_plan(
        match options.route {
            ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact => &*input,
            _ => &source,
        },
        options.request_context.operation,
    );
    let (replayed_session, history_memory) = expand_history(
        &options.state,
        options.memory.as_ref(),
        continuation.as_ref(),
        input,
    )?;
    let input_model = input["model"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("auto");
    let requested = source["model"].as_str().unwrap_or("auto").to_owned();
    let model = match (&options.execution.plan.model_policy, options.provider_test) {
        (_, true) => input_model.into(),
        (RuntimeModelPolicy::Passthrough { .. }, false) => {
            let aliases = adapters::configured_model_aliases(
                &options.stored.provider.settings_config,
                options.stored.app,
                ProviderType::DevinOAuth,
            );
            let find = |name: &str| {
                aliases
                    .iter()
                    .find(|(alias, _)| alias == name)
                    .map(|(_, target)| target.clone())
            };
            find(input_model)
                .or_else(|| {
                    let (base, suffix) = protocol::catalog::selector(input_model);
                    let effort = suffix?;
                    let target = find(base)?;
                    Some(if protocol::catalog::selector(&target).1.is_some() {
                        target
                    } else {
                        format!("{target}:{effort}")
                    })
                })
                .unwrap_or_else(|| input_model.to_owned())
        }
        (RuntimeModelPolicy::Single { upstream_model }, false) => upstream_model.clone(),
    };
    let requested_effort = protocol::catalog::selector(input_model)
        .1
        .or(account
            .catalog
            .resolve(input_model)
            .ok()
            .and_then(|(_, e)| e))
        .or(request::requested_effort(input)?);
    let prepared_memory = transport::reserve(
        options.memory.as_ref(),
        RequestMemoryComponent::NormalizedBody,
        normalized.retained_bytes().saturating_mul(3),
    )?;
    let (session_id, session_source) =
        upstream_session_id(headers, &source, &scope, replayed_session);
    let mut prepared = request::prepare(
        normalized,
        &source,
        options.route,
        &account,
        &model,
        &scope,
        |uid| {
            check_model_cooldown(&options, &account.version, uid)?;
            Ok((
                session_id,
                options.state.next_devin_session_turn(session_id),
            ))
        },
    )?;
    let guided = options.route == ProxyRoute::CodexChatCompletions
        && !options.provider_test
        && !options.request_context.is_health_check
        && prepared.guide_codebuddy(&source);
    let actual_uid = prepared.wire.model_uid.clone();
    // A market order buys a model by its catalog name. The UID only adds the
    // effort the buyer asked for, so it is the same product, not another one.
    let sold = crate::state::token_market::active()
        && account
            .catalog
            .resolve(&requested)
            .is_ok_and(|(sold, _)| sold.id == prepared.model);
    if sold {
        prepared.model = requested.clone();
    }
    let billed_model = if sold {
        requested.clone()
    } else {
        actual_uid.clone()
    };
    let turn = prepared.wire.session.turn;
    super::observe_provider_test_model(&actual_uid);
    let stream = prepared.stream;
    let compact = prepared.compact;
    let include_usage = prepared.include_usage;
    let model_metadata =
        routed_model_metadata(&requested, &billed_model, None, "devin_model_catalog");
    if capture.enabled() {
        capture.event(
            "provider",
            json!({"providerType":"devin_oauth","actualModel":actual_uid,
            "family":options.request_context.client.as_ref().map(|c|c.family.as_str()),
            "codebuddyGuidance":guided,
            "upstreamToolCount":prepared.wire.tools.len(), "turn":turn,
            "maxOutputTokens":prepared.wire.completion.max_tokens,
            "chat":options.route==ProxyRoute::CodexChatCompletions,
            "required":prepared.output_tools.required,"single":prepared.output_tools.single_call}),
        );
        if capture.detailed() {
            // Project only business fields. ClientMetadata contains live credentials.
            let prompts:Vec<_>=prepared.wire.prompts.iter().map(|p|json!({
                "source":p.source,"text":p.text,"resultId":p.result_id,"images":p.images.len(),
                "calls":p.calls.iter().map(|c|json!({"id":c.id,"name":c.name,"arguments":c.arguments})).collect::<Vec<_>>()
            })).collect();
            let tools:Vec<_>=prepared.wire.tools.iter().map(|t|json!({
                "name":t.name,"description":t.description,"parameters":serde_json::from_slice::<Value>(&t.parameters).ok()
            })).collect();
            capture.document(
                "request-upstream",
                json!({"system":prepared.wire.system,"prompts":prompts,"tools":tools}),
            );
        }
    }
    let wire = transport::encode(&prepared.wire, options.memory.as_ref())?;
    let estimate = request_risk(&prepared.wire, wire.len());
    resource_plan.binding_fingerprint = Some(
        crate::domain::sharing::capability_intent::binding_fingerprint(&options.execution.plan),
    );
    let verified_surface = supports_value_text_runtime(
        options.execution.plan.profile_id.as_str(),
        options.execution.plan.driver_id.as_str(),
        options.execution.plan.coding_plan.is_some(),
    );
    let replay_history = if continuation.is_some() {
        std::mem::take(&mut prepared.history)
    } else {
        Vec::new()
    };
    let replay_memory = transport::reserve(
        options.memory.as_ref(),
        RequestMemoryComponent::ReasoningReplay,
        replay_history
            .iter()
            .map(super::super::request_memory::retained_json_bytes)
            .sum(),
    )?;
    // One network attempt may be repeated before any downstream output. Every attempt uses
    // the same prepared request and exact Account version.
    let tool_context = prepared.tool_context.clone();
    let output_params = (
        prepared.model.clone(),
        prepared.compact,
        prepared.output_tools,
        prepared.tool_context,
    );
    drop((
        source,
        prepared.wire,
        inspected,
        history_memory,
        prepared_memory,
    ));
    let mut attempt = 0;
    let mut context = options.request_context.clone();
    context.is_streaming = stream;
    // Devin has no service-tier control on the wire. Price the exact catalog UID.
    context.effective_service_tier = None;
    context.requested_reasoning_effort = requested_effort.map(str::to_owned);
    context.effective_reasoning_effort = account
        .catalog
        .resolve(&actual_uid)
        .ok()
        .and_then(|(_, effort)| effort.map(str::to_owned));
    let (mut running, first, value_attempt) = loop {
        attempt += 1;
        context.attempt_count = Some(attempt);
        ensure_current(&options, &account.version).await?;
        let mut value_attempt = options
            .state
            .admit_share_value_request(
                &context,
                &actual_uid,
                Some("standard"),
                estimate,
                verified_surface,
                Some(resource_plan.clone()),
            )
            .await
            .map_err(value_quota_proxy_error)?;
        ensure_current(&options, &account.version).await?;
        let client = options.state.http_client().await;
        if capture.enabled() {
            capture.event("attempt", json!({"attempt":attempt}));
        }
        permit_market_generation(
            &options.state,
            &options.execution,
            MarketWire::Devin,
            Some(&billed_model),
        )
        .await?;
        let start = transport::send(
            &client,
            &account,
            wire.clone(),
            options.execution.request_timeout(),
            options.memory.clone(),
            value_attempt.as_ref(),
            context.request_id.as_deref(),
        )
        .await;
        let mut running = None;
        let mut disposition = Disposition::Stop;
        let attempt_result = async {
            let mut upstream = start.map_err(|failure| {
                disposition = failure.disposition;
                failure.error
            })?;
            upstream.capture = capture.clone();
            let runner = running.insert(Running {
                upstream,
                disposition: Disposition::Stop,
                actual_uid: actual_uid.clone(),
                output: DevinResponse::new(
                    output_params.0.clone(),
                    output_params.1,
                    options.route == ProxyRoute::ClaudeMessages,
                    output_params.2.clone(),
                    output_params.3.clone(),
                    scope.clone(),
                ),
                retained: transport::reserve(
                    options.memory.as_ref(),
                    RequestMemoryComponent::StreamRetainedState,
                    0,
                )?,
            });
            tokio::time::timeout(options.execution.request_timeout(), runner.next())
                .await
                .unwrap_or_else(|_| {
                    Err(ProxyError {
                        status: StatusCode::GATEWAY_TIMEOUT,
                        message: "Devin did not send a complete response event before the deadline"
                            .into(),
                    })
                })
        }
        .await;
        tracing::debug!(target: "tokenswitch_client::request_audit",
            request_id = context.request_id.as_deref(), catalog = account.catalog.source, %actual_uid,
            session_source, turn, attempt, elapsed_ms = options.started.elapsed().as_millis() as u64,
            "Devin generation first batch");
        match attempt_result {
            Ok(first) => {
                break (
                    running.expect("a batch requires an upstream stream"),
                    first,
                    value_attempt,
                )
            }
            Err(mut error) => {
                let mut usage = TokenUsage::default();
                let mut received = false;
                if let Some(runner) = running.as_ref() {
                    disposition = runner.disposition;
                    received = runner.output.received_frame();
                    usage = runner.usage();
                    runner.audit(&options, error.status);
                    if let Some(guard) = value_attempt.as_ref() {
                        if let Err(err) = guard.observe_tokens(usage, false).await {
                            tracing::warn!(%err, "failed to record Devin usage before first output");
                        }
                    }
                }
                let retryable = match disposition {
                    Disposition::VerifiedEmpty => true,
                    Disposition::NotConnected | Disposition::Unavailable => !received,
                    _ => false,
                };
                if attempt == 1 && retryable && !crate::state::token_market::active() {
                    settle_value_attempt_before_retry(&mut value_attempt).await;
                    continue;
                }
                handle_upstream_failure(
                    &options,
                    &account.version,
                    &actual_uid,
                    disposition,
                    &mut error,
                )
                .await;
                context.failure_kind = match (&value_attempt, error.status) {
                    _ if error.status == StatusCode::FORBIDDEN
                        && error.devin_rejection().is_some() =>
                    {
                        Some(error.error_code().into())
                    }
                    (Some(attempt), StatusCode::UNAUTHORIZED) if attempt.proves_no_usage() => {
                        Some("upstream_auth_rejected".into())
                    }
                    (Some(attempt), _) if attempt.proves_no_usage() => {
                        Some("request_not_sent".into())
                    }
                    (Some(_), StatusCode::UNAUTHORIZED) => Some("upstream_outcome_unknown".into()),
                    _ => None,
                };
                settle(&options, &context, model_metadata, error.status, usage).await;
                return Err(error);
            }
        }
    };
    if let Err(error) = ensure_current(&options, &account.version).await {
        settle(
            &options,
            &context,
            model_metadata,
            error.status,
            running.usage(),
        )
        .await;
        return Err(error);
    }
    let replay = Replay {
        scope: continuation,
        session_id,
        history: replay_history,
        _memory: replay_memory,
    };
    if !stream {
        let final_result = tokio::time::timeout(options.execution.request_timeout(), async {
            let mut next = first;
            loop {
                match next {
                    Batch::Terminal { response, .. } => break Ok(response),
                    Batch::Events(_) => next = running.next().await?,
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            Err(ProxyError {
                status: StatusCode::GATEWAY_TIMEOUT,
                message: "Devin response did not finish before the deadline".into(),
            })
        });
        let usage = running.usage();
        let mut result = async {
            let mut response = final_result?;
            ensure_current(&options, &account.version).await?;
            let mut resources = ResourceUsageObserver::default();
            resources.observe(&response);
            context.value_resources = resources.usage();
            if compact && options.route == ProxyRoute::CodexResponsesCompact {
                response["object"] = json!("response.compaction");
            }
            let mapped = match options.route {
                ProxyRoute::ClaudeMessages => Some(
                    transforms::openai_responses_response_to_anthropic(&response)
                        .map_err(ProxyError::bad_gateway)?,
                ),
                ProxyRoute::CodexChatCompletions => {
                    if response["status"] == "incomplete" {
                        response["output_text"] = json!("");
                    }
                    Some(
                        transforms::openai_responses_response_to_chat(&response)
                            .map_err(ProxyError::bad_gateway)?,
                    )
                }
                _ => None,
            };
            let output = mapped.as_ref().unwrap_or(&response);
            let encoded_len = serialized_json_bytes(output);
            let memory = transport::reserve(
                options.memory.as_ref(),
                RequestMemoryComponent::NormalizedEvent,
                encoded_len,
            )?;
            let bytes = Bytes::from(serde_json::to_vec(output).map_err(ProxyError::bad_gateway)?);
            let bytes = if let Some(memory) = memory {
                memory.retain_bytes(bytes)
            } else {
                bytes
            };
            remember_response(&options.state, replay, &response);
            let mut response = Response::new(Body::from(bytes));
            response
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            Ok::<_, ProxyError>(response)
        }
        .await;
        if let Err(error) = &mut result {
            if error.status == StatusCode::UNAUTHORIZED {
                context.failure_kind = Some("upstream_outcome_unknown".into());
            } else if let Some(reason) = error.devin_rejection() {
                context.failure_kind = Some(reason.code().into());
            }
            handle_upstream_failure(
                &options,
                &account.version,
                &actual_uid,
                running.disposition,
                error,
            )
            .await;
        }
        let status = result
            .as_ref()
            .map(Response::status)
            .unwrap_or_else(|error| error.status);
        running.audit(&options, status);
        settle(&options, &context, model_metadata, status, usage).await;
        return result;
    }

    let first_token_ms = options.started.elapsed().as_millis();
    context.stream_status = Some("in_progress".into());
    let request_id = log_usage(
        &options.state,
        &options.stored,
        200,
        first_token_ms,
        model_metadata,
        TokenUsage::default(),
        context.clone(),
    )
    .await;
    let mut initial_usage = StreamUsageAccumulator::new(InputTokenSemantics::Inclusive);
    // The consumer may drop the response without polling the body even once.
    initial_usage.observe_json(&running.output.observed_usage());
    let guard = ShareStreamInterruptGuard {
        armed: true,
        state: options.state.clone(),
        stored: options.stored.clone(),
        request_id,
        status_code: 200,
        started: options.started,
        first_token_ms: Some(first_token_ms),
        usage: initial_usage,
    };
    let response = stream_response(
        options,
        account.version,
        running,
        first,
        replay,
        tool_context,
        include_usage,
        guard,
    );
    Ok(super::super::value_metering::response(
        response,
        value_attempt,
    ))
}

fn request_risk(wire: &protocol::wire::ChatRequest, framed_bytes: usize) -> RiskEstimate {
    let (image_bytes, image_count) = wire
        .prompts
        .iter()
        .flat_map(|prompt| &prompt.images)
        .fold((0, 0), |(bytes, count), image| {
            (bytes + image.base64_data.len(), count + 1)
        });
    let text_bytes = framed_bytes.saturating_sub(wire.metadata.encoded_len() + image_bytes);
    RiskEstimate {
        input_tokens: (text_bytes as u64).div_ceil(3) + image_count * IMAGE_INPUT_ESTIMATE,
        output_tokens: wire.completion.max_tokens,
    }
}

fn cooldown_binding(options: &DevinForwardOptions, version: &DevinAccountVersion) -> String {
    let key = json!([
        options.execution.plan.runtime_fingerprint,
        version.id,
        version.incarnation,
        version.auth_generation,
        version.token_generation
    ]);
    hex::encode(Sha256::digest(key.to_string().as_bytes()))
}

fn check_model_cooldown(
    options: &DevinForwardOptions,
    version: &DevinAccountVersion,
    uid: &str,
) -> Result<(), ProxyError> {
    if let Some(share) = options.request_context.share_id.as_deref() {
        let now = crate::infra::time::now_ms() as i64;
        if let Some(limit) =
            options
                .state
                .share_model_cooldown(share, &cooldown_binding(options, version), uid, now)
        {
            return Err(ProxyError::rate_limited(
                "Devin model is temporarily busy",
                (limit.until_ms.saturating_sub(now) as u64).div_ceil(1000),
            ));
        }
    }
    Ok(())
}

async fn ensure_current(
    options: &DevinForwardOptions,
    version: &DevinAccountVersion,
) -> Result<(), ProxyError> {
    revalidate_execution_before_account_lease(
        &options.state,
        &options.execution,
        options.request_context.share_id.as_deref(),
        options.stored.app,
    )
    .await?;
    if !options.state.devin_account_is_current(version).await {
        return Err(ProxyError::conflict(
            "Devin Account changed during the request",
        ));
    }
    Ok(())
}

async fn settle(
    options: &DevinForwardOptions,
    context: &UsageLogContext,
    model: UsageModelMetadata,
    status: StatusCode,
    usage: TokenUsage,
) {
    log_invocation_usage(
        &options.state,
        &options.stored,
        status.as_u16(),
        options.started.elapsed().as_millis(),
        model,
        usage,
        context.clone(),
    )
    .await;
    record_provider_outcome(
        &options.state,
        &options.stored,
        provider_outcome_from_status(status.as_u16()),
    )
    .await;
}

fn audit_stream_rejection(options: &DevinForwardOptions, error: &ProxyError) {
    let Some((id, reason)) = options
        .request_context
        .request_id
        .as_deref()
        .zip(error.devin_rejection())
    else {
        return;
    };
    let (status, _) = reason.presentation(options.route == ProxyRoute::ClaudeMessages);
    options.state.enrich_audit_request(
        id,
        AuditRequestDetails {
            upstream_status: Some(error.status.as_u16()),
            usage_outcome_unknown: Some(error.status == StatusCode::UNAUTHORIZED),
            stream_error: Some(crate::logging::AuditStreamError {
                status,
                code: reason.code(),
            }),
            ..Default::default()
        },
    );
}

async fn handle_upstream_failure(
    options: &DevinForwardOptions,
    version: &DevinAccountVersion,
    uid: &str,
    disposition: Disposition,
    error: &mut ProxyError,
) {
    let state = &options.state;
    if error.status == StatusCode::UNAUTHORIZED {
        if let Err(error) = state.reject_devin_account_session(version).await {
            tracing::warn!(%error, "could not persist Devin reauthorization state");
        }
    } else if error.status == StatusCode::TOO_MANY_REQUESTS {
        match disposition {
            Disposition::ModelBusy(seconds) => {
                if let Some(share) = options.request_context.share_id.as_deref() {
                    let now = crate::infra::time::now_ms() as i64;
                    state.mark_share_model_cooldown(
                        share,
                        &cooldown_binding(options, version),
                        uid,
                        now.saturating_add(seconds as i64 * 1000),
                        "devin_model_busy",
                        now,
                    );
                }
            }
            Disposition::AccountLimit { delay, period } => {
                // Fresh quota evidence is already enforced by account admission.
                // Don't persist its deadline as a second independent lock.
                if delay.is_none() {
                    if let Some(seconds) = state.devin_quota_delay(version, period).await {
                        *error = ProxyError::rate_limited("Devin account quota exhausted", seconds);
                        return;
                    }
                }
                state
                    .limit_devin_account(version, delay.unwrap_or(15))
                    .await;
            }
            _ => {}
        }
    }
}

struct Running {
    actual_uid: String,
    disposition: Disposition,
    upstream: transport::DevinStream,
    output: DevinResponse,
    retained: Option<RequestMemoryReservation>,
}

enum Batch {
    Events(Vec<Value>),
    Terminal { response: Value, events: Vec<Value> },
}

impl Running {
    fn usage(&self) -> TokenUsage {
        usage_from_json_with_semantics(
            &self.output.observed_usage(),
            InputTokenSemantics::Inclusive,
        )
    }

    fn audit(&self, options: &DevinForwardOptions, status: StatusCode) {
        self.output.audit(
            options.request_context.request_id.as_deref(),
            &self.actual_uid,
            status,
            options.started,
        );
    }

    async fn next(&mut self) -> Result<Batch, ProxyError> {
        loop {
            match self.upstream.next().await.map_err(|failure| {
                self.disposition = failure.disposition;
                failure.error
            })? {
                Some((frame, _memory)) => {
                    transport::resize(
                        self.retained.as_ref(),
                        self.output.growth_estimate(&frame)?,
                    )?;
                    let events = self.output.push(frame)?;
                    if !events.is_empty() {
                        return Ok(Batch::Events(events));
                    }
                }
                None => {
                    transport::resize(
                        self.retained.as_ref(),
                        self.output
                            .retained_estimate()
                            .saturating_mul(4)
                            .saturating_add(64 * 1024),
                    )?;
                    if self.output.verified_empty() {
                        self.disposition = Disposition::VerifiedEmpty;
                    }
                    let (response, events) = self.output.finish()?;
                    if self.upstream.capture.enabled() {
                        let count = response["output"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|v| {
                                matches!(
                                    v["type"].as_str(),
                                    Some("function_call" | "custom_tool_call")
                                )
                            })
                            .count();
                        self.upstream.capture.event("terminal",json!({"parsedToolCalls":count,"responseStatus":response["status"],"nativeStop":self.upstream.native_stop}));
                        if self.upstream.capture.detailed() {
                            self.upstream
                                .capture
                                .document("response-normalized", response.clone());
                        }
                    }
                    return Ok(Batch::Terminal { response, events });
                }
            }
        }
    }
}

struct Replay {
    scope: Option<PreviousResponseCacheScope>,
    session_id: Uuid,
    history: Vec<Value>,
    _memory: Option<RequestMemoryReservation>,
}

fn binding_scope(options: &DevinForwardOptions, account: &PreparedDevinAccount) -> String {
    let request = &options.request_context;
    let plan = &options.execution.plan;
    let id = json!([
        plan.runtime_fingerprint,
        account.version.id,
        account.version.incarnation,
        account.version.auth_generation,
        account.version.token_generation,
        hex::encode(Sha256::digest(account.fingerprint.as_bytes())),
        request.share_id,
        request
            .user_email
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase),
    ]);
    hex::encode(Sha256::digest(id.to_string().as_bytes()))
}

fn upstream_session_id(
    headers: &HeaderMap,
    source: &Value,
    scope: &str,
    replayed: Option<Uuid>,
) -> (Uuid, &'static str) {
    let body_id = |path: &str| {
        source
            .pointer(path)
            .and_then(Value::as_str)
            .and_then(validated_session_id)
    };
    let header_id = |name: &str| {
        headers
            .get(name)?
            .to_str()
            .ok()
            .and_then(validated_session_id)
    };
    let explicit = [
        "/session_id",
        "/sessionId",
        "/conversation_id",
        "/conversation/id",
        "/conversation",
        "/thread_id",
        "/metadata/session_id",
        "/metadata/sessionId",
    ]
    .into_iter()
    .find_map(body_id)
    .or_else(|| {
        [
            "x-tokenswitch-session-id",
            "thread-id",
            "thread_id",
            "x-thread-id",
            "x-conversation-id",
            "x-claude-code-session-id",
            "claude-code-session-id",
        ]
        .into_iter()
        .find_map(header_id)
    })
    .or_else(|| {
        let metadata = headers.get("x-codex-turn-metadata")?.as_bytes();
        if metadata.len() > 4096 {
            return None;
        }
        let turn: Value = serde_json::from_slice(metadata).ok()?;
        ["thread_id", "session_id"]
            .into_iter()
            .find_map(|key| turn.get(key)?.as_str().and_then(validated_session_id))
    })
    .or_else(|| {
        [
            "session-id",
            "session_id",
            "x-codex-session-id",
            "x-session-id",
            "x-client-session-id",
        ]
        .into_iter()
        .find_map(header_id)
    })
    .or_else(|| {
        source
            .pointer("/metadata/user_id")?
            .as_str()
            .and_then(parse_session_from_user_id)
    })
    .or_else(|| {
        let window = header_id("x-codex-window-id")?;
        match window.rsplit_once(':') {
            Some((id, index)) if index.parse::<u64>().is_ok() => validated_session_id(id),
            _ => Some(window),
        }
    });
    let scoped = |id: String| {
        let id = Uuid::try_parse(&id)
            .map(|uuid| uuid.to_string())
            .unwrap_or(id);
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("tokenswitch:devin:session:v1:{scope}:{id}").as_bytes(),
        )
    };
    // A verified continuation identifies its conversation more precisely than a cache hint.
    if let Some(id) = explicit {
        (scoped(id), "client")
    } else if let Some(id) = replayed {
        (id, "previous_response")
    } else if let Some(id) =
        body_id("/prompt_cache_key").or_else(|| header_id("x-session-affinity"))
    {
        (scoped(id), "cache_hint")
    } else {
        (Uuid::new_v4(), "generated")
    }
}

async fn continuation_scope(
    options: &DevinForwardOptions,
    account: &PreparedDevinAccount,
    binding_scope: &str,
) -> Option<PreviousResponseCacheScope> {
    if !matches!(
        options.route,
        ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact
    ) {
        return None;
    }
    let share_id = options.request_context.share_id.as_deref()?;
    let principal = options
        .request_context
        .user_email
        .as_deref()?
        .trim()
        .to_ascii_lowercase();
    if principal.is_empty() || principal.len() > 320 {
        return None;
    }
    let enabled = options
        .state
        .shares
        .read()
        .await
        .get(share_id)
        .is_some_and(|share| share.enabled && share.previous_response_cache_enabled);
    if !enabled {
        return None;
    }
    Some(PreviousResponseCacheScope {
        share_id: share_id.into(),
        principal,
        provider_id: options.stored.provider.id.clone(),
        provider_revision: options.execution.plan.provider_revision,
        runtime_fingerprint: options.execution.plan.runtime_fingerprint.clone(),
        account_id: account.version.id.clone(),
        account_incarnation: account.version.incarnation,
        auth_identity_generation: account.version.auth_generation,
        token_refresh_generation: account.version.token_generation,
        credential_fingerprint: Sha256::digest(binding_scope.as_bytes()).into(),
        workspace_id: "devin".into(),
    })
}

fn expand_history(
    state: &ServerState,
    budget: Option<&RequestMemoryBudget>,
    scope: Option<&PreviousResponseCacheScope>,
    input: &mut Value,
) -> Result<(Option<Uuid>, Option<RequestMemoryReservation>), ProxyError> {
    let Some(previous) = input
        .get("previous_response_id")
        .filter(|value| !value.is_null())
    else {
        return Ok((None, None));
    };
    let previous = previous
        .as_str()
        .filter(|id| id.starts_with("resp_") && id.len() <= 512)
        .ok_or_else(|| ProxyError::bad_request("invalid Devin previous_response_id"))?;
    let scope = scope.ok_or_else(ProxyError::response_context_unavailable)?;
    let cached = state.previous_response_context_lookup_with(
        scope,
        previous,
        crate::infra::time::now_ms() as i64,
        |items| {
            let bytes = items
                .iter()
                .map(super::super::request_memory::retained_json_bytes)
                .sum::<usize>();
            let memory = transport::reserve(
                budget,
                RequestMemoryComponent::ReasoningReplay,
                bytes.saturating_mul(2),
            )?;
            Ok::<_, ProxyError>((items.to_vec(), memory))
        },
    );
    let Some((mut history, memory)) = cached.items.transpose()? else {
        state.record_previous_response_context_unavailable();
        return Err(ProxyError::response_context_unavailable());
    };
    history.extend(request::input_items(input["input"].take())?);
    input["input"] = json!(history);
    Ok((cached.upstream_session_id, memory))
}

fn remember_response(state: &ServerState, replay: Replay, response: &Value) {
    let Some(scope) = replay.scope else { return };
    if response["status"] != "completed" {
        return;
    }
    let Some(id) = response["id"].as_str() else {
        return;
    };
    let mut history = replay.history;
    if let Some(items) = response["output"].as_array() {
        if items.iter().any(|item| item["type"] == "compaction") {
            history.clear();
        }
        history.extend(items.iter().cloned());
    }
    state.cache_previous_response_context_with_session(
        scope,
        id,
        history,
        Some(replay.session_id),
        crate::infra::time::now_ms() as i64,
    );
}

#[allow(clippy::too_many_arguments)]
fn stream_response(
    options: DevinForwardOptions,
    version: DevinAccountVersion,
    mut running: Running,
    first: Batch,
    replay: Replay,
    tool_context: transforms::ResponsesToolContext,
    include_usage: bool,
    mut guard: ShareStreamInterruptGuard,
) -> Response {
    let route = options.route;
    let mut transformer = StreamEventTransformer::new_with_formats(
        &options.stored,
        route,
        tool_context,
        include_usage,
        Some(UpstreamFormat::OpenAiResponses),
    );
    let body = async_stream::stream! {
        let options = options;
        let mut seen = Vec::new();
        let mut pending = Some(first);
        let mut replay = Some(replay);
        let mut sequence = 0;
        let mut identity = super::super::response_semantics::DeliveredResponseIdentity::default();
        let mut started = false;
        let result: Result<(), ProxyError> = loop {
            let next = match pending.take() {
                Some(batch) => Ok(batch),
                None => running.next().await,
            };
            guard.usage.observe_json(&running.output.observed_usage());
            let (output, events) = match next {
                Ok(Batch::Events(events)) => (None, events),
                Ok(Batch::Terminal { response, events }) => (Some(response), events),
                Err(error) => break Err(error),
            };
            if !started {
                guard.usage.observe_json(&json!({"id": running.output.id}));
                seen.extend(running.output.start());
                started = true;
            }
            seen.extend(events);
            if output.is_some() {
                if let Err(error) = ensure_current(&options, &version).await {
                    break Err(error);
                }
            } else if !options.state.devin_account_is_current(&version).await {
                break Err(ProxyError::conflict("Devin Account changed during the request"));
            }
            let mut encoded = String::new();
            for mut event in seen.drain(..) {
                // Response snapshots contain the client model label and usage defaults.
                if event.get("response").is_none() {
                    guard.usage.observe_json(&event);
                }
                event["sequence_number"] = json!(sequence);
                sequence += 1;
                if let Some(kind) = event["type"].as_str() {
                    encoded.push_str("event: ");
                    encoded.push_str(kind);
                    encoded.push('\n');
                }
                encoded.push_str("data: ");
                encoded.push_str(&event.to_string());
                encoded.push_str("\n\n");
            }
            let transformed = transformer.push(Bytes::from(encoded));
            let mut bytes = match transformed {
                Ok(bytes) => bytes,
                Err(error) => break Err(error),
            };
            if let Some(output) = output {
                match transformer.finish() {
                    Ok(tail) if !tail.is_empty() => {
                        let mut combined = bytes.to_vec();
                        combined.extend_from_slice(&tail);
                        bytes = Bytes::from(combined);
                    }
                    Ok(_) => {}
                    Err(error) => break Err(error),
                }
                let bytes = match retain_event(options.memory.as_ref(), bytes) {
                    Ok(bytes) => bytes,
                    Err(error) => break Err(error),
                };
                if let Some(replay) = replay.take() {
                    remember_response(&options.state, replay, &output);
                }
                running.audit(&options, StatusCode::OK);
                finish_stream(&mut guard, 200, "completed").await;
                if !bytes.is_empty() { yield Ok::<Bytes, std::io::Error>(bytes); }
                break Ok(());
            }
            let bytes = match retain_event(options.memory.as_ref(), bytes) {
                Ok(bytes) => bytes,
                Err(error) => break Err(error),
            };
            if !bytes.is_empty() {
                identity.observe(&bytes);
                yield Ok::<Bytes, std::io::Error>(bytes);
            }
        };
        if let Err(mut error) = result {
            running.audit(&options, error.status);
            handle_upstream_failure(&options, &version, &running.actual_uid, running.disposition, &mut error).await;
            finish_stream(&mut guard, error.status.as_u16(), "failed").await;
            audit_stream_rejection(&options, &error);
            let reason = error.devin_rejection();
            let message = reason.map_or_else(
                || error.client_message().to_owned(),
                |reason| reason.message_for_request(options.request_context.request_id.as_deref()),
            );
            if let Some(bytes) = render_stream_terminal_error(route, &message, error.status.as_u16(), &identity, reason) {
                yield Ok::<Bytes, std::io::Error>(bytes);
            }
        }
        // Both leases are owned by the body until its terminal result or cancellation.
        drop((options.account_in_flight_guard, options.share_invocation_guard));
    };
    let mut response = Response::new(Body::from_stream(body));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response
}

fn retain_event(budget: Option<&RequestMemoryBudget>, bytes: Bytes) -> Result<Bytes, ProxyError> {
    let memory = transport::reserve(budget, RequestMemoryComponent::NormalizedEvent, bytes.len())?;
    Ok(match memory {
        Some(memory) => memory.retain_bytes(bytes),
        None => bytes,
    })
}

async fn finish_stream(guard: &mut ShareStreamInterruptGuard, status: u16, stream_status: &str) {
    guard.disarm();
    let usage = std::mem::take(&mut guard.usage).finish_with_status();
    // A Connect auth trailer arrived after HTTP accepted the stream.
    let log_status = if status == 401 {
        guard.status_code
    } else {
        status
    };
    update_stream_usage_result(
        &guard.state,
        &guard.stored,
        &guard.request_id,
        log_status,
        guard.started.elapsed().as_millis(),
        guard.first_token_ms,
        usage,
        Some(stream_status),
    )
    .await;
    record_provider_outcome(
        &guard.state,
        &guard.stored,
        provider_outcome_from_status(status),
    )
    .await;
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn devin_session_aliases_preserve_namespaces_and_prefer_verified_history_over_cache_hints() {
        let resolve = |header: Option<(&str, &str)>, body, replay| {
            let mut headers = HeaderMap::new();
            if let Some((name, value)) = header {
                headers.insert(
                    axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                    HeaderValue::from_str(value).unwrap(),
                );
            }
            upstream_session_id(&headers, &body, "binding", replay).0
        };
        let explicit = resolve(None, json!({"session_id":"conv:a"}), None);
        let previous = Uuid::new_v4();
        for (header, body) in [
            (None, json!({"conversation_id":"conv:a"})),
            (None, json!({"conversation":{"id":"conv:a"}})),
            (None, json!({"metadata":{"sessionId":"conv:a"}})),
            (Some(("x-codex-window-id", "conv:a:3")), json!({})),
            (
                Some((
                    "x-codex-turn-metadata",
                    r#"{"thread_id":"conv:a","turn_id":"turn-3"}"#,
                )),
                json!({}),
            ),
            (
                Some(("x-session-id", "conv:a")),
                json!({"session_id":"invalid id"}),
            ),
        ] {
            assert_eq!(resolve(header, body, Some(previous)), explicit);
        }
        assert_ne!(
            resolve(None, json!({"session_id":"conv:b"}), None),
            explicit
        );
        assert_eq!(
            resolve(None, json!({"prompt_cache_key":"conv:a"}), None),
            explicit
        );
        assert_eq!(
            resolve(None, json!({"prompt_cache_key":"conv:a"}), Some(previous)),
            previous
        );
        assert_eq!(
            resolve(
                None,
                json!({"sessionId":explicit.to_string().to_uppercase()}),
                None
            ),
            resolve(None, json!({"session_id":explicit.to_string()}), None)
        );
    }
}
