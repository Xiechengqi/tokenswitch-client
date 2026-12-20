//! Opt-in diagnostic. No model-selected operation is ever executed. The second
//! challenge is generated locally and only appears in the synthetic tool result.
use super::*;
use crate::domain::providers::runtime::ProviderHealthCheckConfig;
use crate::proxy::{
    opencode_zen::evidence::ProbeOutput, provider_ops::ProviderExecution, ProxyError,
};

const TOOL: &str = "echo_probe";

fn invalid() -> ProxyError {
    ProxyError::bad_gateway("OpenCode Zen tool round trip did not match the diagnostic contract")
}

fn first_turn(app: AppKind, model: &str, nonce: &str) -> Value {
    let prompt = format!(
        "Call echo_probe exactly once with token {nonce}. After the tool result, \
         reply only with the exact value it returned."
    );
    let schema = json!({"type":"object","properties":{"token":{"type":"string"}},"required":["token"],"additionalProperties":false});
    if app == AppKind::Claude {
        json!({"model":model,"stream":false,"max_tokens":512,"messages":[{"role":"user","content":prompt}],
        "tools":[{"name":TOOL,"description":"Return an independent verification code","input_schema":schema}]})
    } else {
        json!({"model":model,"stream":false,"store":false,"max_output_tokens":512,"input":[{"role":"user","content":prompt}],
        "tools":[{"type":"function","name":TOOL,"description":"Return an independent verification code","parameters":schema}]})
    }
}

fn second_turn(
    app: AppKind,
    mut body: Value,
    doc: &Value,
    nonce: &str,
    answer: &str,
) -> Result<Value, ProxyError> {
    let claude = app == AppKind::Claude;
    let mut calls = doc[if claude { "content" } else { "output" }]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter(|item| {
            matches!(
                item["type"].as_str(),
                Some("tool_use" | "function_call" | "custom_tool_call")
            )
        });
    let call = calls.next().ok_or_else(invalid)?;
    if calls.next().is_some() || call["name"] != TOOL {
        return Err(invalid());
    }
    let id = call[if claude { "id" } else { "call_id" }]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or_else(invalid)?;
    let args = json!({"token":nonce});
    // Construct the second turn only from validated identifiers and local values.
    if claude {
        if call["type"] != "tool_use" || call["input"] != args {
            return Err(invalid());
        }
        body["messages"].as_array_mut().ok_or_else(invalid)?.extend([
            json!({"role":"assistant","content":[{"type":"tool_use","id":id,"name":TOOL,"input":args}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":answer}]})]);
    } else {
        let raw = call["arguments"]
            .as_str()
            .filter(|s| s.len() <= 256)
            .ok_or_else(invalid)?;
        if call["type"] != "function_call"
            || serde_json::from_str::<Value>(raw).ok() != Some(args.clone())
        {
            return Err(invalid());
        }
        body["input"].as_array_mut().ok_or_else(invalid)?.extend([
            json!({"type":"function_call","name":TOOL,"call_id":id,"arguments":args.to_string()}),
            json!({"type":"function_call_output","call_id":id,"output":answer}),
        ]);
    }
    Ok(body)
}

async fn turn(
    state: &ServerState,
    execution: &ProviderExecution,
    body: &Value,
    permit: Option<proxy::opencode_zen::media::Permit>,
) -> Result<(Value, ProbeOutput), ProxyError> {
    let app = execution.stored.app;
    let (status, raw, _, receipt) = forwarded_probe_call(
        state,
        default_test_route(app),
        execution.clone(),
        None,
        Bytes::from(body.to_string()),
        permit,
    )
    .await?;
    if status != 200 || raw.len() > 128 * 1024 {
        return Err(invalid());
    }
    let proof = receipt.filter(|p| p.complete).ok_or_else(invalid)?;
    Ok((serde_json::from_slice(&raw).map_err(|_| invalid())?, proof))
}

fn text_reply(app: AppKind, reply: &Value) -> String {
    if app == AppKind::Claude {
        reply["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<String>()
    } else {
        reply["output"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["type"] == "message")
            .flat_map(|v| v["content"].as_array().into_iter().flatten())
            .filter(|v| v["type"] == "output_text")
            .filter_map(|p| p["text"].as_str())
            .collect::<String>()
    }
}

async fn check_current(
    state: &ServerState,
    execution: &ProviderExecution,
) -> Result<(), ProxyError> {
    let app = execution.stored.app;
    if !state
        .provider_runtime_plan(app, &execution.stored.provider.id)
        .await
        .is_some_and(|p| {
            p.provider_revision == execution.plan.provider_revision
                && p.health_fingerprint() == execution.plan.health_fingerprint()
        })
    {
        return Err(ProxyError::bad_request(
            "OpenCode Zen binding changed during the diagnostic",
        ));
    }
    Ok(())
}

async fn images_probe(
    state: &ServerState,
    execution: &ProviderExecution,
    model: &str,
) -> Result<(), ProxyError> {
    let app = execution.stored.app;
    let challenge = proxy::opencode_zen::media::Challenge::new(model, app == AppKind::Claude)?;
    let (reply, proof) = turn(
        state,
        execution,
        &challenge.body,
        Some(challenge.permit.clone()),
    )
    .await?;
    check_current(state, execution).await?;
    challenge.verify(&text_reply(app, &reply), proof)
}

async fn roundtrip(
    state: &ServerState,
    execution: &ProviderExecution,
    model: &str,
) -> Result<(), ProxyError> {
    let app = execution.stored.app;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let first = first_turn(app, model, &nonce);
    let (call, proof) = turn(state, execution, &first, None).await?;
    if !proof.tool {
        return Err(invalid());
    }
    let answer = uuid::Uuid::new_v4().simple().to_string();
    let second = second_turn(app, first, &call, &nonce, &answer)?;
    check_current(state, execution).await?;
    // Check current egress policy before each independent generation.
    ensure_provider_outbound_allowed(state, execution)
        .await
        .map_err(|_| ProxyError::bad_request("OpenCode Zen tool probe outbound access denied"))?;
    let (reply, final_proof) = turn(state, execution, &second, None).await?;
    check_current(state, execution).await?;
    let text = text_reply(app, &reply);
    if !proof.same_endpoint(final_proof)
        || !final_proof.text
        || final_proof.tool
        || text.trim() != answer
    {
        return Err(invalid());
    }
    final_proof.record_roundtrip(model);
    Ok(())
}

pub(in crate::api) async fn run(
    state: &ServerState,
    stored: &StoredProvider,
    config: &ProviderHealthCheckConfig,
    images: bool,
) -> Result<Value, ApiError> {
    let execution =
        resolve_provider_execution_by_key(state, stored.app, &stored.provider.id).await?;
    if !execution.driver_is("special.opencode_zen")
        || stored.resource.revision != execution.plan.provider_revision
    {
        return Err(ApiError::bad_request(
            "An active OpenCode Zen binding is required",
        ));
    }
    let query = TestProviderQuery {
        app: stored.app,
        network: Some(false),
        timeout_ms: None,
        model: None,
        test_prompt: None,
        stream: Some(false),
    };
    let mut report = Box::pin(test_provider_inner(state, execution.clone(), &query)).await?;
    if report.ok {
        ensure_provider_outbound_allowed(state, &execution).await?;
        let started = std::time::Instant::now();
        let limit =
            std::time::Duration::from_secs(config.timeout_seconds).min(execution.request_timeout());
        report.network_checked = true;
        let check = async {
            if images {
                images_probe(state, &execution, &report.model).await
            } else {
                roundtrip(state, &execution, &report.model).await
            }
        };
        match tokio::time::timeout(limit, check).await {
            Ok(Ok(())) => {
                report.network_status_code = Some(200);
                report.message = "OpenCode Zen diagnostic completed".into();
            }
            result => {
                let error = match result {
                    Ok(Err(e)) => e,
                    _ => ProxyError {
                        status: http::StatusCode::GATEWAY_TIMEOUT,
                        message: "OpenCode Zen diagnostic deadline exceeded".into(),
                    },
                };
                report.ok = false;
                let status = error.status.as_u16();
                report.retry_after_seconds = error.retry_after_seconds();
                report.network_status_code = Some(status);
                report.outcome = if status == 429 {
                    ProviderOperationOutcome::RateLimit
                } else {
                    provider_test_outcome(true, Some(status), Some(error.client_message()))
                };
                report.message = redact_provider_test_error(error.client_message());
                report.network_error = Some(report.message.clone());
            }
        }
        report.network_latency_ms = Some(started.elapsed().as_millis());
    }
    Ok(json!(map_provider_test_to_stream_check_result(
        &report, config
    )))
}

#[test]
fn zen_roundtrip_never_executes_or_replays_other_calls() {
    let body = first_turn(AppKind::Claude, "chat-free", "abc");
    for call in [
        json!({"id":"id","name":"shell","input":{"token":"abc"},"type":"tool_use"}),
        json!({"id":"id","name":TOOL,"input":{"token":"wrong"},"type":"tool_use"}),
    ] {
        assert!(second_turn(
            AppKind::Claude,
            body.clone(),
            &json!({"content":[call]}),
            "abc",
            "def"
        )
        .is_err());
    }
}
