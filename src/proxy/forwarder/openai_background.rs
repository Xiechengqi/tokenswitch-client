//! Native HTTP background jobs. The only generation is the original POST.
//! Subsequent reads and cancellation supply evidence to its Usage revision.
use super::*;
use crate::domain::usage::store::UsageLog;
use crate::domain::usage::value_pricing::ResourceUsageObserver;
use crate::repository::server_sqlite::openai_tasks as tasks;
use sha2::{Digest, Sha256};

use crate::proxy::responses_transport::{
    encode_canonical_json_sse, ResponsesTransportDecoder, ResponsesTransportItem,
};

// The Share lease spans delivery even if the handler returns after the first ID.
pub(super) fn hold<T: Send + 'static>(response: &mut Response, lease: T) {
    let mut data = std::mem::replace(response.body_mut(), Body::empty()).into_data_stream();
    *response.body_mut() = Body::from_stream(async_stream::stream! {
        let _lease=lease;
        while let Some(chunk)=data.next().await{yield chunk;}
    });
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ReadOptions {
    stream: bool,
    after: Option<u64>,
}
impl ReadOptions {
    fn parse(method: &Method, raw: Option<&str>) -> Result<Self, ProxyError> {
        let invalid = || {
            ProxyError::bad_request(
                "Expected GET stream=true with an optional nonnegative starting_after",
            )
        };
        let mut stream = None;
        let mut after = None;
        for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
            if *method != Method::GET {
                return Err(invalid());
            }
            match k.as_ref() {
                "stream" if stream.is_none() => {
                    stream = Some(v.parse::<bool>().map_err(|_| invalid())?)
                }
                "starting_after" if after.is_none() && v.bytes().all(|b| b.is_ascii_digit()) => {
                    after = Some(v.parse::<u64>().map_err(|_| invalid())?)
                }
                _ => return Err(invalid()),
            }
        }
        if after.is_some() && stream != Some(true) {
            return Err(invalid());
        }
        Ok(Self {
            stream: stream.unwrap_or(false),
            after,
        })
    }
}

struct Events {
    response: reqwest::Response,
    decoder: ResponsesTransportDecoder,
    queue: VecDeque<ResponsesTransportItem>,
    last: Option<u64>,
    eof: bool,
    idle: Duration,
}
impl Events {
    fn new(response: reqwest::Response, last: Option<u64>) -> Result<Self, ProxyError> {
        if !response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("text/event-stream")
            })
        {
            return Err(ProxyError::bad_gateway(
                "Expected an OpenAI background event stream",
            ));
        }
        Ok(Self {
            response,
            decoder: ResponsesTransportDecoder::default(),
            queue: VecDeque::new(),
            last,
            eof: false,
            idle: Duration::from_secs(300),
        })
    }
    async fn next_event(&mut self) -> Result<Value, ProxyError> {
        let bad = || ProxyError::bad_gateway("Invalid or incomplete OpenAI background stream");
        loop {
            match self.queue.pop_front() {
                Some(ResponsesTransportItem::Liveness(_)) => continue,
                Some(ResponsesTransportItem::Done) => return Err(bad()),
                Some(ResponsesTransportItem::Json { value, .. }) => {
                    let n = value["sequence_number"].as_u64().ok_or_else(bad)?;
                    if self.last.is_some_and(|prior| prior >= n)
                        || !value["type"]
                            .as_str()
                            .is_some_and(|t| t.starts_with("response."))
                    {
                        return Err(bad());
                    }
                    self.last = Some(n);
                    return Ok(value);
                }
                None if self.eof => return Err(bad()),
                None => {
                    let items = match self.response.chunk().await.map_err(|_| bad())? {
                        Some(chunk) => self.decoder.push(&chunk),
                        None => {
                            self.eof = true;
                            self.decoder.finish()
                        }
                    }
                    .map_err(|_| bad())?;
                    self.queue.extend(items);
                }
            }
        }
    }
    async fn read(&mut self) -> Result<Value, ProxyError> {
        tokio::time::timeout(self.idle, self.next_event())
            .await
            .map_err(|_| ProxyError::bad_gateway("OpenAI background stream timed out"))?
    }
}

fn stream_response(
    state: ServerState,
    log: UsageLog,
    mut events: Events,
    mut first: Option<Value>,
) -> Response {
    let stream: BoxStream<'static, Result<Bytes, ProxyError>> = Box::pin(
        async_stream::try_stream! {
            let id = log.media_task_id.as_deref().ok_or_else(unavailable)?;
            // A cursor may skip already delivered content. Don't infer that a
            // resumed generation produced nothing from the tail alone.
            let mut saw_business = events.last.is_some() && first.is_none();
            loop {
                let mut event = match first.take() {
                    Some(value) => value,
                    None => events.read().await?,
                };
                if event.get("response_id").is_some_and(|value| value != id)
                    || event.get("response").is_some_and(|value| value["id"] != id) {
                    Err(unavailable())?;
                }
                if response_semantics::empty_incomplete(&event,saw_business) {
                    response_semantics::mark_empty_failure(&mut event);
                }
                let terminal = match event["type"].as_str() {
                    Some("response.completed") => Some("completed"),
                    Some("response.cancelled" | "response.canceled") => Some("cancelled"),
                    Some("response.incomplete") => Some("interrupted"),
                    Some("response.failed") => Some("failed"),
                    _ => None,
                };
                if let Some(expected) = terminal {
                    let body = &event["response"];
                    if status(body)? != expected { Err(storage())?; }
                    complete(&state,&log,body,expected).await?;
                }
                saw_business |= response_semantics::classify_value(&event).counts_as_business_output();
                yield encode_canonical_json_sse(event["type"].as_str(),&event);
                if terminal.is_some() { break; }
            }
        },
    );
    (
        [
            (CACHE_CONTROL, "private, no-store"),
            (CONTENT_TYPE, "text/event-stream"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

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
    let mut body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| ProxyError::bad_gateway("Invalid OpenAI background response"))?;
    if response_semantics::empty_incomplete(&body, false) {
        response_semantics::mark_empty_failure(&mut body);
    }
    Ok(body)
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
    if log.is_streaming {
        log.stream_status = Some(terminal.into());
    }
    if body["error"]["code"] == "empty_incomplete_response" {
        log.failure_kind = Some("empty_incomplete_response".into());
    }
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn accepted(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: UsageLogContext,
    binding: &str,
    response: reqwest::Response,
    guard: Option<crate::state::ValueAttemptGuard>,
    model: &str,
    deadlines: Option<(Option<tokio::time::Instant>, Option<Duration>)>,
) -> Result<Response, ProxyError> {
    let mut streaming = None;
    let mut document_value = Value::Null;
    let body = if ctx.is_streaming {
        let mut events = Events::new(response, None)?;
        let (deadline, idle) = deadlines.unwrap_or_default();
        if let Some(deadline) = deadline {
            events.idle = deadline.saturating_duration_since(tokio::time::Instant::now());
        }
        let first = events.read().await?;
        events.idle = idle.unwrap_or(Duration::from_secs(900));
        if !matches!(
            first["type"].as_str(),
            Some("response.created" | "response.queued" | "response.in_progress")
        ) || !matches!(status(&first["response"])?, "pending" | "in_progress")
        {
            return Err(ProxyError::bad_gateway(
                "Missing initial background response identity",
            ));
        }
        streaming = Some((events, first));
        &streaming.as_ref().unwrap().1["response"]
    } else {
        document_value = document(response).await?;
        &document_value
    };
    let id = body["id"]
        .as_str()
        .filter(|s| valid(s))
        .ok_or_else(storage)?;
    let phase = status(body)?;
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
        finish(&mut log, body, phase);
    }
    state
        .push_usage_log(log.clone())
        .await
        .map_err(|_| storage())?;
    if let Some(guard) = guard {
        guard.task_committed();
    }
    crate::state::notify_router_share_log_sync(state);
    if let Some((events, first)) = streaming {
        return Ok(stream_response(state.clone(), log, events, Some(first)));
    }
    Ok((
        [(CACHE_CONTROL, "private, no-store")],
        axum::Json(document_value),
    )
        .into_response())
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

async fn request_for(
    state: &ServerState,
    execution: &ProviderExecution,
    log: &UsageLog,
    method: &Method,
    options: ReadOptions,
) -> Result<reqwest::Response, ProxyError> {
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
    if options.stream {
        url.push_str("?stream=true");
        if let Some(cursor) = options.after {
            url.push_str(&format!("&starting_after={cursor}"));
        }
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
        .request(method.clone(), url);
    if !options.stream {
        request = request.timeout(Duration::from_secs(20));
    }
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = tokio::time::timeout(Duration::from_secs(20), request.send())
        .await
        .map_err(|_| ProxyError::bad_gateway("OpenAI response lookup timed out"))?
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
    Ok(response)
}
async fn fetch(
    state: &ServerState,
    execution: &ProviderExecution,
    log: &UsageLog,
    method: Method,
) -> Result<Value, ProxyError> {
    let response = request_for(state, execution, log, &method, ReadOptions::default()).await?;
    let id = log.media_task_id.as_deref().ok_or_else(unavailable)?;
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
    query: Option<&str>,
) -> Result<Response, ProxyError> {
    let options = ReadOptions::parse(&method, query)?;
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
    if options.stream {
        if !log.is_streaming {
            return Err(ProxyError::bad_request(
                "Only background responses created with stream=true can resume streaming",
            ));
        }
        let response = request_for(state, execution, &log, &method, options).await?;
        let mut events = Events::new(response, options.after)?;
        events.idle = execution
            .stream_idle_timeout()
            .unwrap_or(Duration::from_secs(900))
            .max(Duration::from_secs(900));
        return Ok(stream_response(state.clone(), log, events, None));
    }
    let body = fetch(state, execution, &log, method).await?;
    Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(body)).into_response())
}

async fn poll_one(state: &ServerState, request: String) -> Result<(), ProxyError> {
    let log = read_log(state, request).await?;
    if !pending(&log) || log.openai_background.is_none() {
        return Ok(());
    }
    if current_time_ms()
        >= log
            .created_at_ms
            .saturating_add(tasks::TTL_MS + tasks::RECEIPT_GRACE_MS)
    {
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
    #[tokio::test]
    async fn background_stream_resume_rejects_stale_and_out_of_order_events() {
        for (cursor, sequences) in [
            (Some(3), vec![3]),
            (Some(2), vec![4, 3]),
            (None, vec![0, 0]),
        ] {
            let data = sequences
                .iter()
                .map(|n| {
                    format!(
                        "data: {}\n\n",
                        json!({"type":"response.output_text.delta","sequence_number":n,"delta":"a"})
                    )
                })
                .collect::<String>();
            let response = http::Response::builder()
                .header(CONTENT_TYPE, "text/event-stream")
                .body(data)
                .unwrap()
                .into();
            let mut events = Events::new(response, cursor).unwrap();
            for _ in 1..sequences.len() {
                events.read().await.unwrap();
            }
            assert!(events.read().await.is_err());
        }
    }

    #[tokio::test]
    async fn openai_background_json_preserves_empty_usage_and_interruption_reasons() {
        for reason in [Value::Null, json!("content_filter")] {
            let raw = json!({"id":"resp_job","status":"incomplete","incomplete_details":{"reason":reason},"output":[],"usage":{"input_tokens":4,"output_tokens":0}});
            let response = http::Response::builder()
                .body(raw.to_string())
                .unwrap()
                .into();
            let body = document(response).await.unwrap();
            assert_eq!(body["id"], "resp_job");
            assert_eq!(body["usage"], raw["usage"]);
            assert_eq!(body["status"] == "failed", reason.is_null());
        }
    }

    #[test]
    fn background_cursor_requires_streaming_get() {
        assert_eq!(
            ReadOptions::parse(&Method::GET, Some("stream=true&starting_after=12"))
                .unwrap()
                .after,
            Some(12)
        );
        for raw in [
            "starting_after=1",
            "stream=false&starting_after=9",
            "stream=true&starting_after=-1",
            "stream=yes",
            "stream=true&stream=true",
            "other=1",
        ] {
            assert!(ReadOptions::parse(&Method::GET, Some(raw)).is_err());
        }
        assert!(ReadOptions::parse(&Method::POST, Some("stream=true")).is_err());
    }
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
