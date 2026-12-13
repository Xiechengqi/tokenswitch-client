use super::*;
use crate::{
    domain::muse::BrowserFailure as Failure,
    proxy::muse::MuseScope,
    repository::muse_jobs::{Job, Jobs},
};
use axum::response::IntoResponse;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};

fn failure(e: Failure) -> ProxyError {
    ProxyError {
        status: StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY),
        message: e.message,
    }
}

fn prompt_from_chat(body: &Value) -> Result<String, ProxyError> {
    if body["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty())
        || body.get("tool_choice").is_some_and(|c| c != "none")
    {
        return Err(ProxyError::bad_request(
            "Muse Web accepts text conversations only",
        ));
    }
    let mut lines = Vec::new();
    for row in body["messages"]
        .as_array()
        .ok_or_else(|| ProxyError::bad_request("Muse Web requires messages"))?
    {
        let role = row["role"]
            .as_str()
            .filter(|r| matches!(*r, "system" | "developer" | "user" | "assistant"))
            .ok_or_else(|| ProxyError::bad_request("Unsupported Muse Web message role"))?;
        let content = match &row["content"] {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts
                .iter()
                .map(|p| {
                    p["text"]
                        .as_str()
                        .filter(|_| p["type"] == "text")
                        .ok_or_else(|| ProxyError::bad_request("Muse Web messages require text"))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("\n"),
            _ => return Err(ProxyError::bad_request("Muse Web messages require text")),
        };
        lines.push(format!("{role}: {content}"));
    }
    if lines.is_empty() {
        return Err(ProxyError::bad_request("Muse Web requires a message"));
    }
    let text = lines.join("\n\n");
    if text.len() > 256 * 1024 {
        return Err(ProxyError::bad_request(
            "Muse Web conversation exceeds 256 KiB",
        ));
    }
    Ok(text)
}

pub(super) async fn chat_transport(
    state: &ServerState,
    execution: &ProviderExecution,
    context: &UsageLogContext,
    accounts: &AccountStore,
    body: &Bytes,
) -> reqwest::Response {
    let result:Result<(&str,String),ProxyError>=async {
        let (_,account)=MuseScope::capture(execution,accounts,context)?;
        let doc:Value=serde_json::from_slice(body).map_err(|_|ProxyError::bad_request("Invalid Muse Web request"))?;
        let prompt=prompt_from_chat(&doc)?;
        let reply=state.run_muse_browser(&account,json!({"action":"text","prompt":prompt}),None,None).await.map_err(failure)?;
        let text=reply["text"].as_str().ok_or_else(||ProxyError::bad_gateway("Muse Web returned no text"))?;
        let id=format!("chatcmpl-{}",uuid::Uuid::new_v4());
        let model="muse-chat";
        let created=crate::infra::time::now_ms()/1000;
        if doc["stream"]==true {
            let mut data=String::new();
            for (delta,finish) in [(json!({"role":"assistant","content":text}),Value::Null),(json!({}),json!("stop"))]{
                let frame=json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
                data.push_str(&format!("data: {frame}\n\n"));
            }
            data.push_str("data: [DONE]\n\n");Ok(("text/event-stream",data))
        }else{
            Ok(("application/json",json!({"id":id,"object":"chat.completion","model":model,"created":created,"choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}]}).to_string()))
        }
    }.await;
    let (status, mime, body) = match result {
        Ok((mime, body)) => (StatusCode::OK, mime, body),
        Err(e) => (
            e.status,
            "application/json",
            json!({"error":{"message":e.message}}).to_string(),
        ),
    };
    http::Response::builder()
        .status(status)
        .header("content-type", mime)
        .body(body)
        .unwrap()
        .into()
}

fn public_job(job: &Job) -> Value {
    json!({"id":job.id,"request_id":job.id,"object":job.kind,"status":job.status})
}
fn missing() -> ProxyError {
    ProxyError::not_found("Muse media task was not found")
}
fn job_error(error: anyhow::Error) -> ProxyError {
    match error.to_string().as_str() {
        "idempotency_conflict" => {
            ProxyError::conflict("Idempotency-Key was reused with a different request")
        }
        "media_capacity" => ProxyError::rate_limited("Muse media storage is at capacity", 60),
        _ => ProxyError::bad_gateway("Muse media store unavailable"),
    }
}

fn media_operation(kind: &str) -> crate::domain::usage::store::InferenceOperation {
    use crate::domain::usage::store::InferenceOperation;
    match kind {
        "video" => InferenceOperation::VideoGeneration,
        "edit" => InferenceOperation::ImageEdit,
        _ => InferenceOperation::ImageGeneration,
    }
}
fn media_data(value: &Value, kind: &str) -> Result<(String, Vec<u8>), ProxyError> {
    let mime = value["mime"]
        .as_str()
        .filter(|s| match kind {
            "video" => matches!(*s, "video/mp4" | "video/webm"),
            _ => matches!(*s, "image/png" | "image/jpeg" | "image/webp"),
        })
        .ok_or_else(|| ProxyError::bad_gateway("Unexpected Muse media format"))?;
    let encoded = value["data"]
        .as_str()
        .filter(|s| s.len() <= 32 * 1024 * 1024)
        .ok_or_else(|| ProxyError::bad_gateway("Muse media exceeds the size limit"))?;
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| ProxyError::bad_gateway("Invalid Muse media"))?;
    if bytes.is_empty() {
        return Err(ProxyError::bad_gateway("Empty Muse media"));
    }
    Ok((mime.into(), bytes))
}
async fn media_input(headers: &HeaderMap, body: Bytes, kind: &str) -> Result<Value, ProxyError> {
    if body.len() > 12 * 1024 * 1024 {
        return Err(ProxyError::bad_request(
            "Muse media inputs are limited to 12 MiB",
        ));
    }
    let mut doc: Value = if let Some(content_type) = optional_header(headers, "content-type")
        .filter(|value| kind == "edit" && value.starts_with("multipart/form-data"))
    {
        let boundary = multer::parse_boundary(content_type)
            .map_err(|_| ProxyError::bad_request("Invalid multipart image edit"))?;
        let mut upload = multer::Multipart::new(
            stream::once(async move { Ok::<_, std::io::Error>(body) }),
            boundary,
        );
        let mut doc = json!({});
        while let Some(field) = upload
            .next_field()
            .await
            .map_err(|_| ProxyError::bad_request("Invalid multipart image edit"))?
        {
            let name = field.name().unwrap_or("").to_owned();
            if name == "image" || name == "image[]" {
                if !doc["image"].is_null() {
                    return Err(ProxyError::bad_request(
                        "Muse Web accepts a single edit image",
                    ));
                }
                let mime = field
                    .content_type()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| ProxyError::bad_request("Invalid edit image"))?;
                doc["image"] = json!(format!("data:{mime};base64,{}", STANDARD.encode(bytes)));
            } else {
                doc[name] = json!(field
                    .text()
                    .await
                    .map_err(|_| ProxyError::bad_request("Invalid image edit field"))?);
            }
        }
        doc
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| ProxyError::bad_request("Invalid Muse media request"))?
    };
    let prompt = doc["prompt"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64 * 1024)
        .ok_or_else(|| ProxyError::bad_request("Muse media requires a prompt of at most 64 KiB"))?
        .to_owned();
    if doc.get("n").is_some_and(|n| n != 1 && n != "1")
        || doc.get("mask").is_some()
        || doc["stream"] == true
    {
        return Err(ProxyError::bad_request(
            "Muse Web supports one unmasked media result per request",
        ));
    }
    let instruction = match kind {
        "video" => "Generate a video",
        "edit" => "Edit the attached image",
        _ => "Generate an image",
    };
    let mut command = json!({"action":kind,"prompt":format!("{instruction}: {prompt}")});
    if kind == "edit" {
        let image = doc["image"].take();
        let data = image
            .as_str()
            .or_else(|| image["image_url"].as_str())
            .ok_or_else(|| ProxyError::bad_request("Muse Web requires an inline edit image"))?;
        let (mime, payload) = data
            .strip_prefix("data:")
            .and_then(|s| s.split_once(";base64,"))
            .ok_or_else(|| ProxyError::bad_request("Muse Web requires an inline edit image"))?;
        let value = json!({"mime":mime,"data":payload});
        let (_, bytes) = media_data(&value, "image")
            .map_err(|_| ProxyError::bad_request("Invalid Muse edit image"))?;
        if image::guess_format(&bytes).is_err() {
            return Err(ProxyError::bad_request("Unrecognized edit image format"));
        }
        command["image"] = value;
    }
    Ok(json!({"model":doc["model"],"response_format":doc["response_format"],"command":command}))
}

pub(super) async fn bound_to_share(state: &ServerState, share_id: Option<&str>) -> bool {
    let Some(id) = share_id else { return false };
    state.shares.read().await.get(id).is_some_and(|share| {
        share.bindings.iter().any(|binding| {
            binding.app == AppKind::Codex && binding.provider_type == ProviderType::MuseWeb
        })
    })
}

// Serialize only reservation and admission. Identical submissions can read the
// accepted task while its browser holds the Share's only generation slot.
static MEDIA_ADMISSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) async fn create(
    state: ServerState,
    headers: HeaderMap,
    body: Bytes,
    kind: &'static str,
    mut ctx: UsageLogContext,
) -> Result<Response, ProxyError> {
    let share = ctx.share_id.as_deref().ok_or_else(missing)?;
    state
        .shares
        .read()
        .await
        .check_for_invocation(
            share,
            AppKind::Codex,
            ctx.user_email.as_deref(),
            current_time_ms() as i64,
        )
        .map_err(share_rejection_to_proxy_error)?;
    let execution = select_codex_share_execution(&state, share).await?;
    if !execution.driver_is("special.muse_web") {
        return Err(ProxyError::conflict("Muse Share binding changed"));
    }
    ctx.quota_app = Some(AppKind::Codex);
    ctx.operation = media_operation(kind);
    ctx.started_at_ms = Some(crate::infra::time::now_ms());
    ctx.session_id = session_id_from_request(ProxyRoute::CodexResponses, &headers, &body);
    let accounts = revalidate_execution_before_account_lease(
        &state,
        &execution,
        ctx.share_id.as_deref(),
        AppKind::Codex,
    )
    .await?;
    let (scope, account) = MuseScope::capture(&execution, &accounts, &ctx)?;
    let mut input = media_input(&headers, body, kind).await?;
    let digest = hex::encode(Sha256::digest(
        serde_json::to_vec(&input).expect("media request"),
    ));
    let model = if kind == "video" {
        "muse-video"
    } else {
        "muse-image"
    }
    .to_owned();
    if !input["model"].is_null() && input["model"].as_str() != Some(model.as_str()) {
        return Err(ProxyError::bad_request(format!(
            "Muse Web requires the {model} media model"
        )));
    }
    ProxyError::check_requested_model(&execution.plan.model_policy, Some(&model))?;
    let key = optional_header(&headers, "idempotency-key")
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if key.is_empty() || key.len() > 256 {
        return Err(ProxyError::bad_request("Invalid Idempotency-Key"));
    }
    let jobs = Jobs(state.config_dir.clone());
    let owner = scope.owner();
    let admission = MEDIA_ADMISSION.lock().await;
    state
        .check_muse_media_access(share, &ctx, &model, &execution.plan)
        .await
        .map_err(value_quota_proxy_error)?;
    // Once a reservation can exist, disconnecting the HTTP client must not abandon it.
    tokio::spawn(async move {
        let (job, new) = jobs
            .reserve(
                owner.clone(),
                key,
                format!("{kind}:{digest}"),
                kind.to_string(),
            )
            .await
            .map_err(job_error)?;
        if !new {
            drop(admission);
            let (job, _) = jobs
                .get(owner.clone(), job.id, false)
                .await
                .map_err(job_error)?
                .ok_or_else(missing)?;
            if kind != "video" && job.status == "completed" {
                return image_response(&jobs, &owner, &job, input["response_format"].as_str())
                    .await;
            }
            let status = if job.status == "in_progress" {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            return Ok((status, axum::Json(public_job(&job))).into_response());
        }
        ctx.request_id.get_or_insert_with(|| job.id.clone());
        let payload = serde_json::to_vec(&json!({"model":model,"n":1})).unwrap();
        let admit = async {
            let (name, share_guard) = validate_and_acquire_share_invocation_value_operation(
                &state,
                ctx.share_id.as_deref().ok_or_else(missing)?,
                AppKind::Codex,
                ctx.user_email.as_deref(),
            )
            .await?;
            ctx.share_name = Some(name);
            let account_guard = acquire_account_in_flight(
                &state,
                &execution.stored,
                &accounts,
                &state.account_in_flight.snapshot(),
            )?;
            let attempt =
                super::super::value_metering::admit(&state, &execution, &ctx, &model, &payload)
                    .await?;
            Ok::<_, ProxyError>((share_guard, account_guard, attempt))
        }
        .await;
        let (share_guard, account_guard, attempt) = match admit {
            Ok(guards) => guards,
            Err(error) => {
                jobs.discard_unsubmitted(job.id.clone())
                    .await
                    .map_err(job_error)?;
                return Err(error);
            }
        };
        drop(admission);
        let command = input["command"].take();
        let db = jobs.clone();
        let id = job.id.clone();
        let worker = async move {
            let _guards = (account_guard, share_guard);
            let started = Instant::now();
            let work = async {
                revalidate_execution_before_account_lease(
                    &state,
                    &execution,
                    ctx.share_id.as_deref(),
                    AppKind::Codex,
                )
                .await?;

                let result = state
                    .run_muse_browser(&account, command, Some(&id), attempt.as_ref())
                    .await
                    .map_err(failure)?;
                revalidate_execution_before_account_lease(
                    &state,
                    &execution,
                    ctx.share_id.as_deref(),
                    AppKind::Codex,
                )
                .await?;
                let media = media_data(&result, kind)?;
                state
                    .check_muse_media_access(
                        ctx.share_id.as_deref().ok_or_else(missing)?,
                        &ctx,
                        &model,
                        &execution.plan,
                    )
                    .await
                    .map_err(value_quota_proxy_error)?;
                let measure = if kind == "video" {
                    result["durationMs"]
                        .as_u64()
                        .filter(|n| *n > 0)
                        .map(|n| ("video.output_millisecond", n))
                } else {
                    Some(("image.output", 1))
                };
                if let Some((dimension, quantity)) = measure {
                    ctx.value_resources =
                        Some(crate::domain::usage::value_pricing::ResourceUsage {
                            codex_receipt: None,
                            response_id: None,
                            quantities: [(dimension.into(), quantity)].into(),
                            source: "muse_web_result".into(),
                            estimated: false,
                            version: crate::domain::usage::value_pricing::RESOURCE_ESTIMATE_VERSION
                                .into(),
                        });
                }
                Ok::<_, ProxyError>(media)
            }
            .await;
            let (data, error) = match work {
                Ok(data) => (Some(data), None),
                Err(error) => (None, Some(error)),
            };
            let saved = db.finish(id.clone(), data).await.map_err(job_error);
            let error = match saved.as_deref() {
                Err(_) => Some(ProxyError::bad_gateway("Could not persist Muse media task")),
                Ok("cancelled") => Some(ProxyError::conflict("Muse media task was cancelled")),
                _ => error,
            };
            let status = error.as_ref().map_or(StatusCode::OK, |e| e.status);
            ctx.media_task_id = Some(id);
            ctx.media_status = Some(saved.unwrap_or_else(|_| "interrupted".into()));
            if let Some(attempt) = attempt.as_ref() {
                attempt.mark_upstream_status(status.as_u16());
            }
            log_usage(
                &state,
                &execution.stored,
                status.as_u16(),
                started.elapsed().as_millis(),
                UsageModelMetadata {
                    model: Some(model.clone()),
                    actual_model: Some(model),
                    ..Default::default()
                },
                TokenUsage::default(),
                ctx.clone(),
            )
            .await;
            record_share_invocation_result(
                &state,
                ctx.share_id.as_deref(),
                ctx.user_email.as_deref(),
                ctx.started_at_ms,
                TokenUsage::default(),
            )
            .await;
            if let Some(error) = error {
                Err(error)
            } else {
                Ok(())
            }
        };
        if kind == "video" {
            tokio::spawn(worker);
            return Ok((StatusCode::ACCEPTED, axum::Json(public_job(&job))).into_response());
        }
        worker.await?;
        image_response(&jobs, &owner, &job, input["response_format"].as_str()).await
    })
    .await
    .map_err(|_| ProxyError::bad_gateway("Muse media worker stopped"))?
}

async fn image_response(
    jobs: &Jobs,
    owner: &str,
    job: &Job,
    format: Option<&str>,
) -> Result<Response, ProxyError> {
    let item = if format == Some("url") {
        json!({"url":format!("/v1/muse/media/{}/content",job.id)})
    } else {
        let (_, bytes) = jobs
            .content(owner.into(), job.id.clone())
            .await
            .map_err(job_error)?
            .ok_or_else(missing)?;
        json!({"b64_json":STANDARD.encode(bytes)})
    };
    Ok(
        axum::Json(json!({"created":crate::infra::time::now_ms()/1000,"data":[item],"id":job.id}))
            .into_response(),
    )
}

pub(crate) async fn lookup(
    state: ServerState,
    headers: HeaderMap,
    id: String,
    operation: &str,
) -> Result<Response, ProxyError> {
    if uuid::Uuid::parse_str(&id).is_err() {
        return Err(missing());
    }
    let mut ctx = request_context_from_headers(&headers);
    ctx.quota_app = Some(AppKind::Codex);
    let share = ctx.share_id.as_deref().ok_or_else(missing)?;
    state
        .shares
        .read()
        .await
        .check_for_invocation(
            share,
            AppKind::Codex,
            ctx.user_email.as_deref(),
            current_time_ms() as i64,
        )
        .map_err(share_rejection_to_proxy_error)?;
    let execution = select_codex_share_execution(&state, share).await?;
    if !execution.driver_is("special.muse_web") {
        return Err(missing());
    }
    let accounts =
        revalidate_execution_before_account_lease(&state, &execution, Some(share), AppKind::Codex)
            .await?;
    let (scope, account) = MuseScope::capture(&execution, &accounts, &ctx)?;
    let owner = scope.owner();
    let jobs = Jobs(state.config_dir.clone());
    let (mut job, _) = jobs
        .get(owner.clone(), id.clone(), false)
        .await
        .map_err(job_error)?
        .ok_or_else(missing)?;
    ctx.operation = media_operation(&job.kind);
    let model = if job.kind == "video" {
        "muse-video"
    } else {
        "muse-image"
    };
    state
        .check_muse_media_access(share, &ctx, model, &execution.plan)
        .await
        .map_err(value_quota_proxy_error)?;
    if operation == "content" {
        let (mime, data) = jobs
            .content(owner, id)
            .await
            .map_err(job_error)?
            .ok_or_else(missing)?;
        return Ok((
            [
                (http::header::CONTENT_TYPE, mime.as_str()),
                (http::header::CACHE_CONTROL, "private, no-store"),
            ],
            data,
        )
            .into_response());
    }
    if operation == "cancel" {
        if jobs
            .cancel(owner.clone(), id.clone())
            .await
            .map_err(job_error)?
        {
            job.status = "cancelled".into();
            if let Some(thread) = &job.thread {
                let _ = state
                    .run_muse_browser(
                        &account,
                        json!({"action":"cancel","thread":thread}),
                        None,
                        None,
                    )
                    .await;
            }
        } else {
            job = jobs
                .get(owner, id, false)
                .await
                .map_err(job_error)?
                .ok_or_else(missing)?
                .0;
        }
    } else if job.status == "in_progress" && job.thread.is_some() {
        let (live, claimed) = jobs
            .get(owner, id.clone(), true)
            .await
            .map_err(job_error)?
            .ok_or_else(missing)?;
        job = live;
        if !claimed {
            return Ok(axum::Json(public_job(&job)).into_response());
        }
        let kind = job.kind.clone();
        let thread = job.thread.clone();
        tokio::spawn(async move {
            let result = state
                .run_muse_browser(
                    &account,
                    json!({"action":kind,"thread":thread}),
                    Some(&id),
                    None,
                )
                .await;
            if result
                .as_ref()
                .is_err_and(|e| matches!(e.status, 429 | 503 | 504))
            {
                let _ = jobs.release_resume(id).await;
            } else {
                let data = result.ok().and_then(|value| media_data(&value, &kind).ok());
                let _ = jobs.finish(id, data).await;
            }
        });
    }
    Ok(axum::Json(public_job(&job)).into_response())
}
