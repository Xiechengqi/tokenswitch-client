//! Native HTTP background jobs. The only generation is the original POST.
//! Subsequent reads and cancellation supply evidence to its Usage revision.
use super::*;
use crate::domain::usage::store::UsageLog;
use crate::domain::usage::value_pricing::ResourceUsageObserver;
use crate::repository::server_sqlite::openai_tasks as tasks;
use sha2::{Digest, Sha256};

fn unavailable() -> ProxyError {
    ProxyError::response_context_unavailable()
}
fn storage() -> ProxyError {
    ProxyError::bad_gateway("OpenAI background response state unavailable")
}
fn valid(id: &str) -> bool {
    id.starts_with("resp_")
        && (6..=200).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
fn pending(log: &UsageLog) -> bool {
    matches!(log.media_status.as_deref(), Some("pending" | "in_progress"))
}

pub(super) async fn scope(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: &UsageLogContext,
    check: bool,
) -> Result<String, ProxyError> {
    let config = state.config_snapshot().await;
    let identity = config
        .registered_router_identity()
        .ok_or_else(unavailable)?;
    let email = ctx
        .user_email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .ok_or_else(unavailable)?
        .to_ascii_lowercase();
    let id = ctx.share_id.as_deref().ok_or_else(unavailable)?;
    if check {
        if !crate::repository::server_sqlite::is_committed(&state.config_dir)
            .map_err(|_| storage())?
        {
            return Err(storage());
        }
        let shares = state.shares.read().await;
        let share = shares.get(id).ok_or_else(unavailable)?;
        if !crate::state::openai_account::access::permitted(
            &state.config_dir,
            &config,
            &execution.plan,
            share,
            &email,
            &["background".into()],
        ) {
            return Err(unavailable());
        }
    }
    let binding = crate::domain::sharing::capability_intent::binding_fingerprint(&execution.plan);
    let data = json!([
        config.router_api_base(),
        identity.installation_id,
        id,
        email,
        binding
    ]);
    Ok(hex::encode(Sha256::digest(data.to_string())))
}

async fn document(mut response: reqwest::Response) -> Result<Value, ProxyError> {
    let bytes = crate::infra::http::read_response_body_limited(&mut response, 16 * 1024 * 1024)
        .await
        .map_err(|_| {
            ProxyError::bad_gateway("Incomplete or oversized OpenAI background response")
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ProxyError::bad_gateway("Invalid OpenAI background response"))
}

fn status(value: &Value) -> Result<&'static str, ProxyError> {
    match value["status"].as_str() {
        Some("queued") => Ok("pending"),
        Some("in_progress") => Ok("in_progress"),
        Some("completed") => Ok("completed"),
        Some("cancelled" | "canceled") => Ok("cancelled"),
        Some("incomplete") => Ok("interrupted"),
        Some("failed") => Ok("failed"),
        _ => Err(ProxyError::bad_gateway("Invalid OpenAI response status")),
    }
}

fn finish(log: &mut UsageLog, body: &Value, terminal: &str) {
    let now = current_time_ms();
    let usage = usage_from_json_with_semantics(body, InputTokenSemantics::Inclusive);
    log.completed_at_ms = now;
    log.end_to_end_duration_ms = now.saturating_sub(log.started_at_ms);
    log.duration_ms = log.end_to_end_duration_ms;
    log.media_status = Some(terminal.into());
    log.usage_state = if usage.has_observation() {
        UsageState::Observed
    } else {
        UsageState::Missing
    };
    log.input_tokens = usage.input_tokens;
    log.raw_input_tokens = usage.raw_input_tokens;
    log.output_tokens = usage.output_tokens;
    log.cache_read_tokens = usage.cache_read_tokens;
    log.cache_creation_tokens = usage.cache_creation_tokens;
    log.cache_creation_details = usage.cache_creation_details;
    log.total_tokens = usage.total_tokens;
    let mut resources = ResourceUsageObserver::default();
    resources.observe(body);
    log.value_resources = resources.usage();
    let mut evidence = ResponseModelEvidence::default();
    evidence.observe(body);
    evidence.apply(log);
    log.outcome = match terminal {
        "completed" => UsageOutcome::Success,
        "failed" => UsageOutcome::UpstreamError,
        _ => UsageOutcome::Interrupted,
    };
    if terminal != "completed" && !usage.has_observation() {
        log.failure_kind = Some("upstream_outcome_unknown".into());
    }
    log.usage_revision = log.usage_revision.saturating_add(1);
    log.reset_router_sync_state();
}

pub(super) async fn accepted(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: UsageLogContext,
    binding: &str,
    response: reqwest::Response,
    guard: Option<crate::state::ValueAttemptGuard>,
    model: &str,
) -> Result<Response, ProxyError> {
    let body = document(response).await?;
    let id = body["id"]
        .as_str()
        .filter(|s| valid(s))
        .ok_or_else(storage)?;
    let phase = status(&body)?;
    let mut log = crate::proxy::usage::prepare_usage_log(
        state,
        &execution.stored,
        200,
        0,
        UsageModelMetadata {
            model: Some(model.into()),
            actual_model: Some(model.into()),
            ..Default::default()
        },
        TokenUsage::default(),
        ctx,
    )
    .await;
    log.media_task_id = Some(id.into());
    log.openai_background = Some(binding.into());
    log.media_status = Some(phase.into());
    if pending(&log) {
        log.outcome = UsageOutcome::Pending;
        log.usage_state = UsageState::Pending;
        log.completed_at_ms = 0;
    } else {
        finish(&mut log, &body, phase);
    }
    state.push_usage_log(log).await.map_err(|_| storage())?;
    if let Some(guard) = guard {
        guard.task_committed();
    }
    crate::state::notify_router_share_log_sync(state);
    Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(body)).into_response())
}

async fn read_log(state: &ServerState, request: String) -> Result<UsageLog, ProxyError> {
    state
        .query_usage(move |u| u.find_request(&request))
        .await
        .map_err(|_| storage())?
        .ok_or_else(unavailable)
}

async fn complete(
    state: &ServerState,
    log: &UsageLog,
    body: &Value,
    phase: &str,
) -> Result<(), ProxyError> {
    if matches!(phase, "pending" | "in_progress") {
        return Ok(());
    }
    let changed = state
        .update_usage_log_if(&log.request_id, |current| {
            if !pending(current)
                || current.openai_background != log.openai_background
                || current.media_task_id != log.media_task_id
            {
                return false;
            }
            finish(current, body, phase);
            true
        })
        .await
        .map_err(|_| storage())?;
    if changed {
        crate::state::notify_router_share_log_sync(state);
    }
    Ok(())
}

async fn fetch(
    state: &ServerState,
    execution: &ProviderExecution,
    log: &UsageLog,
    method: Method,
) -> Result<Value, ProxyError> {
    let id = log
        .media_task_id
        .as_deref()
        .filter(|s| valid(s))
        .ok_or_else(unavailable)?;
    if method == Method::DELETE && pending(log) {
        return Err(ProxyError::bad_request(
            "Cancel the active response before deletion",
        ));
    }
    let mut url = format!("{}/{}", openai_key::endpoint(execution)?, id);
    if method == Method::POST {
        url.push_str("/cancel");
    }
    let accounts = accounts_snapshot_for_execution_auth(state, execution).await?;
    let mut headers = vec![];
    execution.apply_auth_for_method(
        method.as_str(),
        &mut headers,
        &mut url,
        &execution.materialize_auth(&accounts)?,
    )?;
    execution.finalize_outbound_identity(&mut headers)?;
    let mut request = state
        .provider_http_client(execution.plan.driver_id.as_str())
        .await
        .request(method.clone(), url)
        .timeout(Duration::from_secs(20));
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .send()
        .await
        .map_err(|_| ProxyError::bad_gateway("OpenAI response lookup failed"))?;
    if !response.status().is_success() {
        if response.status() == StatusCode::NOT_FOUND {
            return Err(unavailable());
        }
        return Err(ProxyError {
            status: response.status(),
            message: "OpenAI response operation failed".into(),
        });
    }
    let body = document(response).await?;
    if body["id"] != id {
        return Err(unavailable());
    }
    if method != Method::DELETE {
        complete(state, log, &body, status(&body)?).await?;
    }
    Ok(body)
}

pub(super) async fn lookup(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: &UsageLogContext,
    id: &str,
    method: Method,
) -> Result<Response, ProxyError> {
    if !valid(id) {
        return Err(unavailable());
    }
    let scope = scope(state, execution, ctx, true).await?;
    let dir = state.config_dir.clone();
    let key = id.to_owned();
    let request =
        tokio::task::spawn_blocking(move || tasks::lookup(&dir, &key, current_time_ms() as i64))
            .await
            .map_err(|_| storage())?
            .map_err(|_| storage())?
            .ok_or_else(unavailable)?;
    let log = read_log(state, request).await?;
    if log.openai_background.as_deref() != Some(scope.as_str())
        || log.media_task_id.as_deref() != Some(id)
    {
        return Err(unavailable());
    }
    ensure_share_model_available(
        state,
        execution,
        ctx.share_id.as_deref(),
        log.actual_model.as_deref(),
    )
    .await?;
    let body = fetch(state, execution, &log, method).await?;
    Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(body)).into_response())
}

async fn poll_one(state: &ServerState, request: String) -> Result<(), ProxyError> {
    let log = read_log(state, request).await?;
    if !pending(&log) || log.openai_background.is_none() {
        return Ok(());
    }
    if current_time_ms() >= log.created_at_ms.saturating_add(tasks::TTL_MS) {
        return complete(state, &log, &Value::Null, "interrupted").await;
    }
    let execution = {
        let store = state.providers.read().await;
        let record = store
            .providers
            .iter()
            .find(|p| p.app == AppKind::Codex && p.provider.id == log.provider_id)
            .ok_or_else(unavailable)?;
        ProviderExecution::from_store(&store, record.clone())?
    };
    let ctx = UsageLogContext {
        share_id: log.share_id.clone(),
        user_email: log.user_email.clone(),
        ..Default::default()
    };
    // A permission change blocks further delivery but never erases a debit.
    if !openai_key::enabled(&execution)
        || log.openai_background.as_deref()
            != Some(scope(state, &execution, &ctx, false).await?.as_str())
    {
        return Err(unavailable());
    }
    fetch(state, &execution, &log, Method::GET).await?;
    Ok(())
}

pub(crate) async fn poll_pending(state: &ServerState) {
    let dir = state.config_dir.clone();
    let Ok(Ok(rows)) =
        tokio::task::spawn_blocking(move || tasks::pending(&dir, current_time_ms() as i64)).await
    else {
        return;
    };
    stream::iter(rows)
        .for_each_concurrent(4, |request| async move {
            if !state.is_shutting_down() {
                let _ = poll_one(state, request).await;
            }
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_background_limits_identity_and_status() {
        assert!(valid("resp_alpha-42"));
        for value in [
            "resp_",
            "resp_x/cancel",
            "resp_%2f",
            "../resp_y",
            "resp_a?key",
        ] {
            assert!(!valid(value));
        }
        assert_eq!(status(&json!({"status":"queued"})).unwrap(), "pending");
        assert!(status(&json!({"status":"invented"})).is_err());
    }
}
