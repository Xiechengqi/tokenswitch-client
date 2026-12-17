//! Admin probes use the saved provider's normal execution path. The caller
//! selects a bounded fixture, never a URL, body, prompt or credential.
use super::*;
use crate::proxy::{codex_models::openai_api, provider_ops::ProviderExecution, ProxyRoute};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Probe {
    model: String,
    kind: Kind,
    confirm_charge: bool,
}
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Text,
    Function,
    Structured,
}

pub(super) fn describe(plan: &ProviderRuntimePlan) -> Value {
    let selected = model(plan);
    let permitted = plan
        .model_policy
        .request_filter()
        .is_none_or(|filter| filter.allows(&selected));
    let efforts = match openai_api::lookup(&selected) {
        Some(openai_api::Model::Reasoning { levels, .. }) => levels,
        _ => &[],
    };
    json!({"model":selected,"features":openai_api::features(&selected),"efforts":efforts,"permitted":permitted,
        "fixed":matches!(plan.model_policy,RuntimeModelPolicy::Single{..})})
}

fn fixture(plan: &ProviderRuntimePlan, probe: &Probe) -> Result<Value> {
    let id = probe.model.as_str();
    if !probe.confirm_charge
        || plan
            .model_policy
            .request_filter()
            .is_some_and(|f| !f.allows(id))
        || matches!(&plan.model_policy,RuntimeModelPolicy::Single{upstream_model} if upstream_model!=id)
    {
        return Err("probe_denied");
    }
    let features = openai_api::features(id).ok_or("probe_denied")?;
    let mut body = json!({"model":id,"input":"Reply with OK.","max_output_tokens":256,"store":false,"stream":false});
    if let Some(openai_api::Model::Reasoning { levels, .. }) = openai_api::lookup(id) {
        body["reasoning"] = json!({"effort":levels[0]});
    }
    match probe.kind {
        Kind::Text => {}
        Kind::Function => {
            body["input"] = json!("Call the ping function once.");
            body["tools"] = json!([{"type":"function","name":"ping","parameters":{"type":"object","properties":{},"required":[],"additionalProperties":false},"strict":true}]);
            body["tool_choice"] = json!({"type":"function","name":"ping"});
        }
        Kind::Structured if features.structured => {
            body["input"] = json!("Return ok true.");
            body["text"] = json!({"format":{"type":"json_schema","name":"ping","strict":true,"schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}}});
        }
        Kind::Structured => return Err("probe_denied"),
    }
    Ok(body)
}

fn verified(kind: Kind, body: &Value) -> bool {
    body["status"] == "completed"
        && body["output"].as_array().is_some_and(|items| {
            items.iter().any(|item| {
                if matches!(kind, Kind::Function) {
                    return item["type"] == "function_call"
                        && item["name"] == "ping"
                        && item["arguments"]
                            .as_str()
                            .and_then(|v| serde_json::from_str::<Value>(v).ok())
                            .is_some_and(|v| v == json!({}));
                }
                item["type"] == "message"
                    && item["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| {
                            part["type"] == "output_text"
                                && part["text"].as_str().is_some_and(|text| match kind {
                                    Kind::Structured => {
                                        serde_json::from_str::<Value>(text).ok()
                                            == Some(json!({"ok":true}))
                                    }
                                    _ => !text.trim().is_empty(),
                                })
                        })
                    })
            })
        })
}
impl ServerStateInner {
    pub(super) async fn run_openai_probe(self: &Arc<Self>, request: &Command) -> Result<Value> {
        let probe = request.probe.as_ref().ok_or("probe_denied")?;
        let (execution, slot, body) = {
            let store = self.providers.read().await;
            let plan = plan_for(&store, request)?;
            let body = fixture(&plan, probe)?;
            let record = store
                .providers
                .iter()
                .find(|p| p.app == AppKind::Codex && p.provider.id == request.provider_id)
                .ok_or(STALE)?;
            let execution =
                ProviderExecution::from_store(&store, record.clone()).map_err(|_| STALE)?;
            (execution, self.openai_accounts.slot(&plan), body)
        };
        let _guard = slot.gate.try_lock().map_err(|_| "busy")?;
        {
            let mut last = lock(&slot.last_probe);
            if last.is_some_and(|at| at.elapsed() < Duration::from_secs(10)) {
                return Err("too_many_requests");
            }
            *last = Some(Instant::now());
        }
        let start = Instant::now();
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-tokenswitch-health-check",
            http::HeaderValue::from_static("1"),
        );
        let response = Box::pin(crate::proxy::forward_provider_test(
            self.clone(),
            ProxyRoute::CodexResponses,
            execution,
            None,
            headers,
            body.to_string().into(),
        ))
        .await
        .map_err(|_| "unavailable")?;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .map_err(|_| "invalid_response")?;
        let document = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
        let store = self.providers.read().await;
        plan_for(&store, request)?;
        Ok(
            json!({"verified":status.is_success() && verified(probe.kind,&document),"httpStatus":status.as_u16(),
            "elapsedMs":start.elapsed().as_millis(),"tokens":document["usage"]["total_tokens"].as_u64()}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn probe_requires_actual_successful_output() {
        let v = json!({"status":"completed","output":[{"type":"function_call","name":"ping","arguments":"{}"}]});
        assert!(verified(Kind::Function, &v));
        assert!(!verified(Kind::Text, &v));
        assert!(!verified(
            Kind::Structured,
            &json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"OK"}]}]})
        ));
        assert!(!verified(
            Kind::Function,
            &json!({"status":"incomplete","output":v["output"]})
        ));
    }
}
