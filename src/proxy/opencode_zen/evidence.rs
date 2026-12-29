//! Only observed protocol fields enter this process-local, bounded admin view.
//! Never retain prompts, answers, client identities or tool arguments.
use super::{base_model_id, CatalogEndpoint, ZenWire, WIRE_PROFILE};
use crate::proxy::{provider_ops::ProviderExecution, streaming::StreamUsageResult, ProxyError};
use crate::state::ServerState;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default, Clone, Copy, Debug)]
pub(in crate::proxy) struct Output {
    pub text: bool,
    pub tool: bool,
    pub refusal: bool,
    pub reasoning: bool,
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

impl Output {
    fn block(&mut self, block: &Value) {
        match block["type"].as_str() {
            Some("message") => {
                for part in block["content"].as_array().into_iter().flatten() {
                    if matches!(
                        part["type"].as_str(),
                        Some("text" | "output_text" | "refusal" | "tool_use")
                    ) {
                        self.block(part);
                    }
                }
            }
            Some("output_text" | "text" | "text_delta") => self.text |= nonempty(&block["text"]),
            Some("thinking" | "thinking_delta") => self.reasoning |= nonempty(&block["thinking"]),
            Some("reasoning") => {
                self.reasoning |= block["summary"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|p| nonempty(&p["text"])))
            }
            Some("refusal") => self.refusal |= nonempty(&block["refusal"]),
            Some("tool_use" | "function_call" | "custom_tool_call") => self.tool = true,
            _ => {}
        }
    }

    pub fn observe(&mut self, wire: ZenWire, v: &Value) {
        match wire {
            ZenWire::Chat => {
                let choice = &v["choices"][0];
                let msg = choice.get("delta").unwrap_or(&choice["message"]);
                self.reasoning |=
                    crate::proxy::chat_reasoning::text(msg).is_some_and(|s| !s.trim().is_empty());
                self.text |= nonempty(&msg["content"]);
                self.tool |= msg["tool_calls"].as_array().is_some_and(|c| !c.is_empty())
                    || msg["function_call"].is_object();
                self.refusal |= nonempty(&msg["refusal"]);
            }
            ZenWire::Messages => {
                for key in ["content_block", "delta"] {
                    self.block(&v[key]);
                }
                self.block(v);
                self.refusal |=
                    v["stop_reason"] == "refusal" || v["delta"]["stop_reason"] == "refusal";
            }
            ZenWire::Responses => {
                match v["type"].as_str() {
                    Some(
                        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta",
                    ) => self.reasoning |= nonempty(&v["delta"]),
                    Some("response.output_text.delta") => self.text |= nonempty(&v["delta"]),
                    Some("response.refusal.delta") => self.refusal |= nonempty(&v["delta"]),
                    Some("response.output_item.done") => self.block(&v["item"]),
                    _ => {}
                }
                for item in v.get("response").unwrap_or(v)["output"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    self.block(item);
                }
            }
        }
    }

    pub fn empty_error(self) -> ProxyError {
        ProxyError::bad_gateway(if self.reasoning {
            "OpenCode Zen finished with reasoning only"
        } else {
            "OpenCode Zen finished without a visible answer or tool call"
        })
    }

    pub fn present(self) -> bool {
        self.text || self.tool || self.refusal
    }
}

/// The response status cannot be changed after a downstream frame. The
/// in-process management probe can still inspect the final driver verdict.
#[derive(Clone, Copy)]
pub(crate) struct ProbeOutput {
    pub text: bool,
    pub tool: bool,
    pub complete: bool,
    pub(super) public: bool,
    pub(super) endpoint: CatalogEndpoint,
    pub(super) catalog_at_ms: i64,
}
impl ProbeOutput {
    pub(crate) fn same_endpoint(self, other: Self) -> bool {
        self.endpoint == other.endpoint && self.public == other.public
    }

    pub(crate) fn record_roundtrip(self, model: &str) {
        if self.public && self.complete && self.text && !self.tool {
            record(
                model,
                self.endpoint,
                "tool_roundtrip",
                "probe",
                None,
                Stages::default(),
            );
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct ProbeReceipt(Arc<Mutex<Option<Result<ProbeOutput, ProxyError>>>>);

impl ProbeReceipt {
    pub(in crate::proxy) fn finish(&self, result: Result<ProbeOutput, ProxyError>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    }
    pub(crate) fn take(&self) -> Result<ProbeOutput, ProxyError> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_else(|| {
                Err(ProxyError::bad_gateway(
                    "OpenCode Zen probe missing terminal evidence",
                ))
            })
    }
}

#[derive(Default, Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::proxy) struct Stages {
    pub wire: Option<ZenWire>,
    pub runtime_ms: Option<u64>,
    pub queue_ms: Option<u64>,
    pub headers_ms: Option<u64>,
    pub first_output_ms: Option<u64>,
    pub total_ms: Option<u64>,
}

struct Sample {
    model: String,
    endpoint: CatalogEndpoint,
    operation: &'static str,
    source: &'static str,
    at: i64,
    first: Option<u128>,
    timings: std::collections::VecDeque<(i64, u128)>,
    stages: Stages,
}

const TTL: i64 = 600_000;
static SAMPLES: Mutex<std::collections::VecDeque<Sample>> =
    Mutex::new(std::collections::VecDeque::new());

fn record(
    model: &str,
    endpoint: CatalogEndpoint,
    operation: &'static str,
    source: &'static str,
    first: Option<u128>,
    stages: Stages,
) {
    let mut samples = SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    // A busy text model must not evict its most recent tool verification.
    let now = chrono::Utc::now().timestamp_millis();
    let mut timings = samples
        .iter()
        .position(|s| {
            s.model == base_model_id(model)
                && s.endpoint == endpoint
                && s.operation == operation
                && s.source == source
        })
        .and_then(|i| samples.remove(i))
        .map(|s| s.timings)
        .unwrap_or_default();
    timings.retain(|(at, _)| (0..TTL).contains(&(now - *at)));
    if let Some(ms) = first {
        if timings.len() == 31 {
            timings.pop_front();
        }
        timings.push_back((now, ms));
    }
    while samples.len() >= 512 {
        samples.pop_front();
    }
    samples.push_back(Sample {
        model: base_model_id(model).to_owned(),
        endpoint,
        operation,
        source,
        at: now,
        first,
        timings,
        stages,
    });
}

pub(super) fn view(model: &str, endpoint: CatalogEndpoint) -> Value {
    let now = chrono::Utc::now().timestamp_millis();
    let samples = SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    let mut history = Vec::new();
    for s in samples
        .iter()
        .rev()
        .filter(|s| s.model == model && s.endpoint == endpoint && (0..TTL).contains(&(now - s.at)))
        .take(8)
    {
        let mut samples = s
            .timings
            .iter()
            .filter(|(at, _)| (0..TTL).contains(&(now - *at)))
            .map(|(_, ms)| *ms)
            .collect::<Vec<_>>();
        samples.sort_unstable();
        let median = if samples.is_empty() {
            None
        } else {
            Some(samples[(samples.len() - 1) / 2].saturating_add(samples[samples.len() / 2]) / 2)
        };
        history.push(json!({"operation":s.operation,"source":s.source,"atMs":s.at,"expiresAtMs":s.at+TTL,"firstTokenMs":s.first,
            "sampleCount":samples.len(),"medianFirstTokenMs":median,"stages":s.stages}));
    }
    drop(samples);
    json!({"version":WIRE_PROFILE,"history":history,"cooldowns":super::lane::active_for(model)})
}

#[test]
fn zen_admin_latency_is_bounded_and_keeps_operations_separate() {
    let model = "median-samples-free";
    for n in 1..=40 {
        record(
            model,
            CatalogEndpoint::Chat,
            "text",
            "traffic",
            Some(n),
            Stages::default(),
        );
    }
    let history = &view(model, CatalogEndpoint::Chat)["history"];
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["sampleCount"], 31);
    assert_eq!(history[0]["medianFirstTokenMs"], 25);
}

#[test]
fn zen_diagnostic_evidence_does_not_cross_legacy_and_modern_routes() {
    let model = "endpoint-history-free";
    let proof = ProbeOutput {
        text: true,
        tool: false,
        complete: true,
        public: true,
        endpoint: CatalogEndpoint::Chat,
        catalog_at_ms: 0,
    };
    let legacy = ProbeOutput {
        endpoint: CatalogEndpoint::LegacyChat,
        ..proof
    };
    assert!(!proof.same_endpoint(legacy));
    assert!(proof.same_endpoint(proof));
    proof.record_roundtrip(model);
    assert_eq!(
        view(model, proof.endpoint)["history"][0]["operation"],
        "tool_roundtrip"
    );
    assert_eq!(view(model, legacy.endpoint)["history"], json!([]));
}

pub(in crate::proxy) fn matches_model(receipt: &StreamUsageResult, model: &str) -> bool {
    !receipt.parse_error
        && !receipt.response_model.service_tier_conflict
        && !receipt.response_model.conflict
        && receipt.response_model.model.as_deref() == Some(base_model_id(model))
}

pub(in crate::proxy) struct Invocation {
    pub model: String,
    pub catalog_at_ms: i64,
    pub probe: bool,
    pub public: bool,
    pub endpoint: CatalogEndpoint,
    pub result: ProbeReceipt,
    pub stages: Stages,
}

impl Invocation {
    pub async fn completed(
        &self,
        state: &ServerState,
        execution: &ProviderExecution,
        receipt: &StreamUsageResult,
        output: Output,
        incomplete: bool,
        first: Option<u128>,
    ) {
        let verified = matches_model(receipt, &self.model);
        self.result.finish(Ok(ProbeOutput {
            text: verified && output.text && !output.refusal,
            tool: verified && output.tool && !output.refusal,
            catalog_at_ms: self.catalog_at_ms,
            complete: verified && !incomplete && !output.refusal,
            public: self.public,
            endpoint: self.endpoint,
        }));
        if !verified || incomplete || output.refusal || !output.present() || !self.public {
            return;
        }
        let now = chrono::Utc::now().timestamp_millis();
        record(
            &self.model,
            self.endpoint,
            if output.tool { "tool_call" } else { "text" },
            if self.probe { "probe" } else { "traffic" },
            first,
            self.stages,
        );
        if self.probe {
            return;
        }
        let plan = &execution.plan;
        let Some(model) = plan
            .health_probe_model()
            .filter(|m| base_model_id(m) == base_model_id(&self.model))
        else {
            return;
        };
        let stored = &execution.stored;
        let id = &stored.provider.id;
        use crate::domain::health::{
            ObservationPolicy, ProviderHealthObservation, ProviderHealthStatus,
        };
        if !state
            .usage
            .read()
            .await
            .provider_health
            .get(stored.app, id)
            .is_some_and(|old| old.status == ProviderHealthStatus::Unhealthy)
        {
            return;
        }
        let observation = ProviderHealthObservation {
            app: stored.app,
            provider_id: id.clone(),
            provider_revision: plan.provider_revision,
            runtime_fingerprint: plan.health_fingerprint(),
            status: ProviderHealthStatus::Healthy,
            checked_at_ms: now.max(0) as u128,
            source: "zen-live".into(),
            status_code: Some(200),
            latency_ms: None,
            model: Some(model.to_owned()),
            error_category: None,
            error_message: None,
            transient_failure: false,
        };
        if let Err(error) = state
            .record_health_with_policy(observation, ObservationPolicy::LiveRecovery)
            .await
        {
            tracing::warn!(%error,"Zen traffic health recovery failed");
        }
    }
}
