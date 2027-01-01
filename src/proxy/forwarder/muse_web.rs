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

fn inline_image(data: &str) -> Result<Value, ProxyError> {
    let (mime, payload) = data
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .ok_or_else(|| ProxyError::bad_request("Muse requires inline reference images"))?;
    let image = json!({"mime":mime,"data":payload});
    media_data(&image, "image")
        .map_err(|_| ProxyError::bad_request("Invalid Muse reference image"))?;
    Ok(image)
}

fn prompt_from_chat(body: &Value) -> Result<(String, Vec<Value>), ProxyError> {
    let mut images = Vec::new();
    let mut image_bytes = 0usize;
    if body["tools"]
        .as_array()
        .is_some_and(|tools| !tools.is_empty())
        || body.get("tool_choice").is_some_and(|c| c != "none")
    {
        return Err(ProxyError::bad_request(
            "Muse Web chat does not support tools",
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
            Value::Array(parts) => {
                let mut fragments = Vec::new();
                for part in parts {
                    match part["type"].as_str() {
                        Some("text" | "input_text" | "output_text") => fragments.push(
                            part["text"]
                                .as_str()
                                .ok_or_else(|| ProxyError::bad_request("Invalid Muse text"))?
                                .to_owned(),
                        ),
                        Some("image_url" | "input_image" | "image") if role == "user" => {
                            let data =
                                if part["type"] == "image" && part["source"]["type"] == "base64" {
                                    format!(
                                        "data:{};base64,{}",
                                        part["source"]["media_type"].as_str().unwrap_or(""),
                                        part["source"]["data"].as_str().unwrap_or("")
                                    )
                                } else {
                                    part.pointer("/image_url/url")
                                        .or_else(|| part.get("image_url"))
                                        .and_then(Value::as_str)
                                        .ok_or_else(|| {
                                            ProxyError::bad_request(
                                                "Muse requires inline reference images",
                                            )
                                        })?
                                        .to_owned()
                                };
                            image_bytes = image_bytes.saturating_add(data.len());
                            if image_bytes > 12 * 1024 * 1024 {
                                return Err(ProxyError::bad_request("Muse images exceed 12 MiB"));
                            }
                            let image = inline_image(&data)?;
                            let index = if let Some(i) = images.iter().position(|v| v == &image) {
                                i + 1
                            } else {
                                if images.len() >= 4 {
                                    return Err(ProxyError::bad_request(
                                        "Muse accepts up to four reference images",
                                    ));
                                }
                                images.push(image);
                                images.len()
                            };
                            fragments.push(format!("[Image {index}]"));
                        }
                        _ => {
                            return Err(ProxyError::bad_request(
                                "Muse Web requires text or inline user images",
                            ))
                        }
                    }
                }
                fragments.join("\n")
            }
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
    Ok((text, images))
}

pub(super) async fn chat_transport(
    state: &ServerState,
    execution: &ProviderExecution,
    context: &UsageLogContext,
    accounts: &AccountStore,
    body: &Bytes,
) -> reqwest::Response {
    let request = (|| {
        let (_, account) = MuseScope::capture(execution, accounts, context)?;
        let doc: Value = serde_json::from_slice(body)
            .map_err(|_| ProxyError::bad_request("Invalid Muse Web request"))?;
        let (prompt, images) = prompt_from_chat(&doc)?;
        let resources =
            crate::domain::usage::value_pricing::resource_request_plan(&doc, context.operation);
        Ok::<_, ProxyError>((account, prompt, images, resources, doc["stream"] == true))
    })();
    let id = format!("chatcmpl-{}", uuid::Uuid::new_v4());
    let model = "muse-chat";
    let created = crate::infra::time::now_ms() / 1000;
    let result=async{
        let (account,prompt,images,resources,streaming)=request?;
        let mut command=json!({"action":"text","prompt":prompt,"stream":streaming});
        if !images.is_empty(){command["images"]=Value::Array(images);}
        let context=context.clone();
        let plan=execution.plan.clone();
        if streaming {
            // Keep the browser future inside the response body. Dropping the stream drops
            // the child and its locks, and a slow reader cannot build an unbounded queue.
            let state=state.clone();
            let frames=async_stream::stream! {
                let (tx,mut rx)=tokio::sync::mpsc::channel(4);
                let run=state.run_muse_browser_stream(&account,command,None,Some((&context,&plan,model,None,Some(resources))),Some(tx));
                tokio::pin!(run);
                let mut first=true;
                let mut finished=None;
                loop{
                    tokio::select!{
                        reply=&mut run, if finished.is_none()=>{finished=Some(reply);}
                        delta=rx.recv()=>{
                            let Some(delta)=delta else{break};
                            let mut content=json!({"content":delta});
                            if first{content["role"]=json!("assistant");first=false;}
                            let frame=json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":[{"index":0,"delta":content,"finish_reason":null}]});
                            yield Ok::<_,std::io::Error>(Bytes::from(format!("data: {frame}\n\n")));
                        }
                    }
                }
                let reply=match finished{Some(v)=>v,None=>run.await};
                if let Err(error)=reply {
                    let frame=json!({"error":{"code":"muse_web_failed","message":error.message,"status":error.status}});
                    yield Ok(Bytes::from(format!("data: {frame}\n\n")));
                }else{
                    let frame=json!({"id":id,"object":"chat.completion.chunk","created":created,"model":model,"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
                    yield Ok(Bytes::from(format!("data: {frame}\n\ndata: [DONE]\n\n")));
                }
            };
            Ok::<_,ProxyError>(("text/event-stream",reqwest::Body::wrap_stream(frames)))
        }else{
            let reply=state.run_muse_browser(&account,command,None,Some((&context,&plan,model,None,Some(resources)))).await.map_err(failure)?;
            let text=reply["text"].as_str().ok_or_else(||ProxyError::bad_gateway("Muse Web returned no text"))?;
            Ok(("application/json",reqwest::Body::from(json!({"id":id,"object":"chat.completion","model":model,"created":created,"choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}]}).to_string())))
        }
    }.await;
    let (status, mime, body) = match result {
        Ok((mime, body)) => (StatusCode::OK, mime, body),
        Err(e) => (
            e.status,
            "application/json",
            reqwest::Body::from(json!({"error":{"message":e.message}}).to_string()),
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
    let mut result = json!({"id":job.id,"request_id":job.id,"object":job.kind,"status":job.status});
    if job.status == "completed" {
        result["url"] = json!(format!("/v1/muse/media/{}/content", job.id));
    }
    if job.status == "cancelled" {
        result["upstream_stop_confirmed"] = json!(job.stopped);
    }
    if job.status != "cancelled" {
        if let Some(code) = &job.error {
            result["error"] = json!({"code":code});
        }
        if job.retry_after > 0 {
            result["retry_after"] = json!(job.retry_after);
        }
    }
    if job.recoveries > 0 {
        result["recovery_attempts"] = json!(job.recoveries);
    }
    if job.legacy || (job.kind == "video" && job.status == "completed" && job.duration_missing) {
        result["metering"] = json!("verification_required");
    }
    result
}
fn missing() -> ProxyError {
    ProxyError::not_found("Muse media task was not found")
}
fn job_error(error: anyhow::Error) -> ProxyError {
    match error.to_string().as_str() {
        "idempotency_conflict" => {
            ProxyError::conflict("Idempotency-Key was reused with a different request")
        }
        message if message.starts_with("video_wait:") => ProxyError::rate_limited(
            "Muse video quota is temporarily exhausted",
            message
                .trim_start_matches("video_wait:")
                .parse::<u64>()
                .unwrap_or(60)
                .clamp(1, 60),
        ),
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
    let valid = match mime {
        "video/mp4" => bytes.get(4..8) == Some(b"ftyp"),
        "video/webm" => bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]),
        _ => image::guess_format(&bytes).is_ok_and(|format| format.to_mime_type() == mime),
    };
    if !valid {
        return Err(ProxyError::bad_gateway(
            "Muse media type does not match its content",
        ));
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
        .filter(|value| value.starts_with("multipart/form-data"))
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
            if matches!(
                name.as_str(),
                "image" | "image[]" | "input_reference" | "reference_images"
            ) {
                let mime = field
                    .content_type()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|_| ProxyError::bad_request("Invalid edit image"))?;
                if doc["images"].is_null() {
                    doc["images"] = json!([]);
                }
                let files = doc["images"]
                    .as_array_mut()
                    .ok_or_else(|| ProxyError::bad_request("Invalid reference images"))?;
                files.push(json!(format!(
                    "data:{mime};base64,{}",
                    STANDARD.encode(bytes)
                )));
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
    let fields = doc
        .as_object()
        .ok_or_else(|| ProxyError::bad_request("Invalid Muse media request"))?;
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "prompt"
                | "model"
                | "image"
                | "images"
                | "reference_images"
                | "input_reference"
                | "n"
                | "response_format"
                | "async"
                | "stream"
        )
    }) {
        return Err(ProxyError::bad_request("Unsupported Muse media option. Size, duration, masks and quality overrides are unavailable"));
    }
    if doc.get("n").is_some_and(|n| n != 1 && n != "1")
        || doc
            .get("stream")
            .is_some_and(|s| s != false && s != "false")
        || doc
            .get("response_format")
            .is_some_and(|v| v != "url" && v != "b64_json")
        || doc
            .get("async")
            .is_some_and(|v| !v.is_boolean() && v != "true" && v != "false")
    {
        return Err(ProxyError::bad_request(
            "Muse supports one result, optional async and url or b64_json format",
        ));
    }
    let instruction = match kind {
        "video" => "Generate a video",
        "edit" => "Edit the attached image",
        _ => "Generate an image",
    };
    let mut command = json!({"action":kind,"prompt":format!("{instruction}: {prompt}")});
    let mut images = Vec::new();
    for field in ["image", "images", "input_reference", "reference_images"] {
        let Some(value) = doc.get_mut(field).map(Value::take) else {
            continue;
        };
        let inputs = match value {
            Value::Array(items) => items,
            v => vec![v],
        };
        for image in inputs {
            if images.len() == 4 {
                return Err(ProxyError::bad_request(
                    "Muse accepts up to four reference images",
                ));
            }
            let data = image
                .as_str()
                .or_else(|| image["image_url"].as_str())
                .ok_or_else(|| ProxyError::bad_request("Muse requires inline reference images"))?;
            let image = inline_image(data)?;
            images.push(image);
        }
    }
    if kind == "edit" && images.is_empty() {
        return Err(ProxyError::bad_request(
            "Muse requires an inline edit image",
        ));
    }
    if !images.is_empty() {
        command["images"] = Value::Array(images);
    }
    let mut input =
        json!({"model":doc["model"],"response_format":doc["response_format"],"command":command});
    if doc["async"] == true || doc["async"] == "true" {
        input["async"] = json!(true);
    }
    Ok(input)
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
        .map_err(|e| record_share_rejection(&state, ctx.request_id.as_deref(), e))?;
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
    let asynchronous = kind == "video" || input["async"] == true;
    let requested_model = input["model"].as_str().map(str::to_owned);
    if let Some(alias) = requested_model.as_deref() {
        match alias {
            "muse-image-2.0" => input["model"] = json!("muse-image"),
            "muse-video-2.0" => input["model"] = json!("muse-video"),
            _ => {}
        }
    }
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
    // The previous format hashed a null model when omitted. Keep that
    // digest readable while canonicalizing every new reservation.
    let hash = |doc: &Value| {
        format!(
            "{kind}:{}",
            hex::encode(Sha256::digest(
                serde_json::to_vec(doc).expect("media request"),
            ))
        )
    };
    input["model"] = Value::Null;
    let omitted_model_digest = hash(&input);
    input["model"] = json!(model);
    let digest = hash(&input);
    if let Err(error) =
        ProxyError::check_requested_model(&execution.plan.model_policy, Some(&model))
    {
        crate::proxy::record_model_block(&state, &execution.stored, &ctx, &error, false).await;
        return Err(error);
    }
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
                digest,
                Some(omitted_model_digest),
                kind.to_string(),
                hex::encode(Sha256::digest(
                    serde_json::to_vec(&(
                        "muse-video",
                        &account.id,
                        account.auth_identity_generation,
                        account
                            .raw
                            .as_ref()
                            .and_then(|v| v.get("museScopePrivateKey")),
                    ))
                    .expect("account scope"),
                )),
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
            state
                .reconcile_muse_jobs(Some(job.id.clone()))
                .await
                .map_err(job_error)?;
            if !asynchronous && job.status == "completed" {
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
        ctx.attempt_count = Some(1);
        ctx.media_task_id = Some(job.id.clone());
        ctx.usage_state = Some(crate::domain::usage::store::UsageState::NotApplicable);
        let payload = serde_json::to_vec(&json!({"model":model,"n":1})).unwrap();
        let admit = async {
            let (name, share_guard) = validate_and_acquire_share_invocation_value_operation(
                &state,
                ctx.request_id.as_deref(),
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
            let original = super::super::usage::prepare_usage_log(
                &state,
                &execution.stored,
                200,
                0,
                UsageModelMetadata {
                    model: Some(model.clone()),
                    requested_model,
                    ..Default::default()
                },
                TokenUsage::default(),
                ctx.clone(),
            )
            .await;
            jobs.bind(job.id.clone(), original.clone())
                .await
                .map_err(job_error)?;
            if asynchronous {
                let mut pending = original;
                pending.status_code = 202;
                pending.media_status = Some("in_progress".into());
                pending.usage_state = crate::domain::usage::store::UsageState::Pending;
                pending.outcome = crate::domain::usage::store::UsageOutcome::Pending;
                pending.completed_at_ms = 0;
                state.push_usage_log(pending).await.map_err(job_error)?;
            }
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
        let owner_for_worker = owner.clone();
        let worker = async move {
            let _guards = (account_guard, share_guard);
            let result = match revalidate_execution_before_account_lease(
                &state,
                &execution,
                ctx.share_id.as_deref(),
                AppKind::Codex,
            )
            .await
            {
                Ok(_) => state
                    .run_muse_browser(
                        &account,
                        command,
                        Some(&id),
                        Some((&ctx, &execution.plan, &model, attempt, None)),
                    )
                    .await
                    .map_err(failure),
                Err(e) => Err(e),
            };
            complete(
                &state,
                &db,
                &execution,
                &ctx,
                &owner_for_worker,
                &id,
                kind,
                result,
            )
            .await
        };
        if asynchronous {
            tokio::spawn(worker);
            return Ok((StatusCode::ACCEPTED, axum::Json(public_job(&job))).into_response());
        }
        if let Err(error) = worker.await {
            let pending = jobs
                .get(owner.clone(), job.id.clone(), false)
                .await
                .map_err(job_error)?;
            if let Some((pending, _)) =
                pending.filter(|(j, _)| j.status == "in_progress" && j.thread.is_some())
            {
                return Ok((StatusCode::ACCEPTED, axum::Json(public_job(&pending))).into_response());
            }
            return Err(error);
        }
        image_response(&jobs, &owner, &job, input["response_format"].as_str()).await
    })
    .await
    .map_err(|_| ProxyError::bad_gateway("Muse media worker stopped"))?
}

#[allow(clippy::too_many_arguments)]
async fn complete(
    state: &ServerState,
    db: &Jobs,
    execution: &ProviderExecution,
    ctx: &UsageLogContext,
    owner: &str,
    id: &str,
    kind: &str,
    reply: Result<Value, ProxyError>,
) -> Result<(), ProxyError> {
    let result = async {
        let result = reply?;
        let accounts = revalidate_execution_before_account_lease(
            state,
            execution,
            ctx.share_id.as_deref(),
            AppKind::Codex,
        )
        .await?;
        if MuseScope::capture(execution, &accounts, ctx)?.0.owner() != owner {
            return Err(missing());
        }
        let model = if kind == "video" {
            "muse-video"
        } else {
            "muse-image"
        };
        ProxyError::check_requested_model(&execution.plan.model_policy, Some(model))?;
        state
            .check_muse_media_access(
                ctx.share_id.as_deref().ok_or_else(missing)?,
                ctx,
                model,
                &execution.plan,
            )
            .await
            .map_err(value_quota_proxy_error)?;
        Ok((
            media_data(&result, kind)?,
            result["durationMs"]
                .as_u64()
                .filter(|ms| *ms > 0 && *ms <= 86_400_000),
        ))
    }
    .await;
    let (data, duration, error) = match result {
        Ok((data, duration)) => (Some(data), duration, None),
        Err(error) => {
            if db.discard_unsubmitted(id.into()).await.map_err(job_error)? {
                state
                    .reconcile_muse_jobs(Some(id.into()))
                    .await
                    .map_err(job_error)?;
                return Err(error);
            }
            if matches!(error.status.as_u16(), 429 | 502 | 503 | 504)
                && error.message != "muse_media_quota_exhausted"
            {
                let reason = match error.message.as_str() {
                    "muse_media_busy" => "muse_media_busy",
                    _ if error.status.as_u16() == 504 => "muse_media_pending",
                    _ => "muse_media_outcome_unknown",
                };
                if db
                    .release_resume(id.into(), reason)
                    .await
                    .map_err(job_error)?
                {
                    return Err(error);
                }
            }
            (None, None, Some(error))
        }
    };
    let status = db
        .finish(
            id.into(),
            data,
            duration,
            error
                .as_ref()
                .map(|e| match (e.status.as_u16(), e.message.as_str()) {
                    (429, "muse_media_quota_exhausted") => "muse_media_quota_exhausted",
                    (422, "muse_media_refused") => "muse_media_refused",
                    _ => "muse_media_outcome_unknown",
                }),
        )
        .await
        .map_err(job_error)?;
    state
        .reconcile_muse_jobs(Some(id.into()))
        .await
        .map_err(job_error)?;
    if status == "cancelled" {
        return Err(ProxyError::conflict("Muse media task was cancelled"));
    }
    if let Some(error) = error {
        return Err(error);
    }
    if status != "completed" {
        return Err(ProxyError::conflict("Muse media task is no longer active"));
    }
    Ok(())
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
        .map_err(|e| record_share_rejection(&state, ctx.request_id.as_deref(), e))?;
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
    if let Err(error) = ProxyError::check_requested_model(&execution.plan.model_policy, Some(model))
    {
        crate::proxy::record_model_block(&state, &execution.stored, &ctx, &error, false).await;
        return Err(error);
    }
    if operation == "content" {
        if job.status != "completed" {
            return Err(missing());
        }
        state
            .reconcile_muse_jobs(Some(id.clone()))
            .await
            .map_err(job_error)?;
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
                let confirmation = state
                    .run_muse_browser(
                        &account,
                        json!({"action":"cancel","thread":thread,"baseline":job.baseline}),
                        None,
                        None,
                    )
                    .await;
                if confirmation.is_ok_and(|v| v["stopped"] == true) {
                    jobs.confirm_stop(id.clone()).await.map_err(job_error)?;
                    job.stopped = true;
                }
            }
        } else {
            job = jobs
                .get(owner, id.clone(), false)
                .await
                .map_err(job_error)?
                .ok_or_else(missing)?
                .0;
        }
    } else if job.status == "in_progress" && job.thread.is_some() {
        let (live, claimed) = jobs
            .get(owner.clone(), id.clone(), true)
            .await
            .map_err(job_error)?
            .ok_or_else(missing)?;
        job = live;
        if claimed {
            let kind = job.kind.clone();
            let thread = job.thread.clone();
            let baseline = job.baseline.clone();
            tokio::spawn(async move {
                let result = state
                    .run_muse_browser(
                        &account,
                        json!({"action":kind,"thread":thread,"baseline":baseline}),
                        Some(&id),
                        None,
                    )
                    .await
                    .map_err(failure);
                if let Err(error) =
                    complete(&state, &jobs, &execution, &ctx, &owner, &id, &kind, result).await
                {
                    tracing::debug!(
                        status = error.status.as_u16(),
                        "Muse thread recovery did not deliver a result"
                    );
                }
            });
            return Ok(axum::Json(public_job(&job)).into_response());
        }
    }
    // A worker can finish between the first read and the conditional
    // resume/cancel. Reconcile the exact terminal state being delivered.
    if job.status != "in_progress" {
        state
            .reconcile_muse_jobs(Some(id))
            .await
            .map_err(job_error)?;
    }
    Ok(axum::Json(public_job(&job)).into_response())
}
