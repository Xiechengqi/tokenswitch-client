//! A cancelled downstream may miss an already-running generation's receipt.
//! The existing usage owner reads the same stream, never retries and does
//! not turn a downstream cancellation into a successful delivery.
use super::*;
use tokio::sync::{Semaphore, SemaphorePermit};

const LIMIT: usize = 2 * 1024 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(8);

pub(super) fn enabled() -> bool {
    std::env::var("TOKENSWITCH_OPENAI_DISCONNECT_RECEIPT")
        .is_ok_and(|v| matches!(v.trim(), "true" | "1"))
}

pub(super) struct Receipt {
    inner: BoxStream<'static, Result<Bytes, StreamReadError>>,
    inspector: ResponsesSseInspector,
    normalized: bool,
    deadline: tokio::time::Instant,
    _memory: Option<RequestMemoryReservation>,
    _slot: SemaphorePermit<'static>,
}
impl Receipt {
    pub(super) fn take(source: &mut StreamForwardState) -> Option<Self> {
        if !source.openai_drain
            || source.state.is_shutting_down()
            || !source.received_any_chunk
            || source.terminal_frame_sent
            || source.responses_semantics.as_ref()?.terminal().is_some()
            || source
                .responses_semantics
                .as_ref()?
                .retained_transport_bytes()
                > LIMIT
            || source.pending_chunk.is_some()
            || source.usage.retained_bytes() > LIMIT
        {
            return None;
        }
        let now = tokio::time::Instant::now();
        let deadline = now + Duration::from_secs(5);
        let deadline = source
            .text_upstream_deadline
            .unwrap_or(deadline)
            .min(deadline);
        if deadline <= now {
            return None;
        }
        let slot = SLOTS.try_acquire().ok()?;
        let memory = source
            .request_memory
            .as_ref()
            .map(|b| b.reserve(RequestMemoryComponent::TransportPending, 4 * LIMIT))
            .transpose()
            .ok()?;
        let inspector = source.responses_semantics.take()?;
        Some(Self {
            inner: std::mem::replace(&mut source.inner, Box::pin(stream::empty())),
            inspector,
            normalized: source.normalize_responses_transport,
            deadline,
            _memory: memory,
            _slot: slot,
        })
    }

    async fn read(&mut self, usage: &mut StreamUsageAccumulator) -> &'static str {
        let mut remaining = LIMIT;
        while remaining > 0 {
            let chunk = match self.inner.next().await {
                Some(Ok(chunk)) if chunk.len() <= remaining => chunk,
                Some(Ok(_)) => return "size_limit",
                Some(Err(_)) => return "upstream_error",
                None => {
                    if let Ok(tail) = self.inspector.finish_normalized() {
                        if self.normalized {
                            usage.push(&tail.normalized);
                        }
                    }
                    return if self.inspector.terminal().is_some() {
                        "terminal"
                    } else {
                        "eof"
                    };
                }
            };
            remaining -= chunk.len();
            let Ok(batch) = self.inspector.push_normalized(&chunk) else {
                return "invalid";
            };
            usage.push(if self.normalized {
                &batch.normalized
            } else {
                &chunk
            });
            if self.inspector.terminal().is_some() {
                return "terminal";
            }
        }
        "size_limit"
    }
    pub(super) async fn collect(
        mut self,
        state: &ServerState,
        usage: &mut StreamUsageAccumulator,
    ) -> Option<ReportedResponseModel> {
        let mut shutdown = state.subscribe_shutdown();
        if *shutdown.borrow() {
            return None;
        }
        let outcome = tokio::select! {
            biased;
            _=shutdown.changed()=>"shutdown",
            _=tokio::time::sleep_until(self.deadline)=>"timeout",
            result=self.read(usage)=>result,
        };
        metrics::counter!("tokenswitch_openai_disconnect_receipts_total","outcome"=>outcome)
            .increment(1);
        self.inspector.reported_model()
    }
}

// Non-streaming callers can go away while a 2xx body is aggregating.
// On ordinary completion the read and all guards return synchronously to
// the forwarder. Only a cancelled waiter can transfer that same read.
type Leases = (
    Option<crate::state::ValueAttemptGuard>,
    Option<AccountInFlightGuard>,
    Option<ShareInFlightGuard>,
);
type OwnedRead<T> =
    std::pin::Pin<Box<dyn std::future::Future<Output = (reqwest::Response, T)> + Send>>;
pub(super) fn document_usage(document: Value, context: &mut UsageLogContext) -> TokenUsage {
    document_usage_with_terminal(document, context, None)
}

pub(super) fn document_usage_with_terminal(
    document: Value,
    context: &mut UsageLogContext,
    terminal: Option<&str>,
) -> TokenUsage {
    let mut observer = crate::domain::usage::value_pricing::ResourceUsageObserver::default();
    observer.observe_with_responses_terminal(&document, terminal);
    context.value_resources = observer.usage();
    let mut response_model = ResponseModelEvidence::default();
    response_model.observe(&document);
    context.response_model = Some(response_model);
    usage_from_json_with_semantics(&document, InputTokenSemantics::Inclusive)
}

pub(super) struct Buffered<T: Send + 'static> {
    state: ServerState,
    stored: StoredProvider,
    started: Instant,
    ctx: UsageLogContext,
    model: UsageModelMetadata,
    read: Option<OwnedRead<T>>,
    evidence: fn(T, &mut UsageLogContext) -> TokenUsage,
    leases: Option<Leases>,
    progress: Option<SharedProgress>,
}

impl<T: Send + 'static> Buffered<T> {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run(
        state: &ServerState,
        stored: &StoredProvider,
        started: Instant,
        ctx: &UsageLogContext,
        model: UsageModelMetadata,
        progress: Option<SharedProgress>,
        leases: Leases,
        read: OwnedRead<T>,
        evidence: fn(T, &mut UsageLogContext) -> TokenUsage,
    ) -> (reqwest::Response, T, Leases) {
        let mut owner = Box::new(Self {
            state: state.clone(),
            stored: stored.clone(),
            started,
            ctx: ctx.clone(),
            model,
            read: Some(read),
            evidence,
            leases: Some(leases),
            progress,
        });
        let (response, result) = owner.read.as_mut().expect("pending read").await;
        owner.read.take();
        (
            response,
            result,
            owner.leases.take().expect("leases belong to read"),
        )
    }
}
impl<T: Send + 'static> Drop for Buffered<T> {
    fn drop(&mut self) {
        let Some(read) = self.read.take() else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let snapshot = self
            .progress
            .as_ref()
            .and_then(|progress| progress.lock().ok().map(|p| *p));
        let slot = SLOTS.try_acquire().ok();
        if slot.is_none() && snapshot.is_none() {
            return;
        }
        if self.state.is_shutting_down() {
            return;
        }
        let state = self.state.clone();
        let stored = self.stored.clone();
        let mut context = std::mem::take(&mut self.ctx);
        let started = self.started;
        let model = std::mem::take(&mut self.model);
        let evidence = self.evidence;
        let leases = self.leases.take();
        let mut shutdown = state.subscribe_shutdown();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        handle.spawn(self.state.track_usage_finalizer(async move {
            let _slot = slot;
            let _leases = leases;
            if *shutdown.borrow() {
                return;
            }
            let mut usage = tokio::select! {
                biased;
                _=std::future::ready(()), if _slot.is_none()=>TokenUsage::default(),
                _=shutdown.changed()=>TokenUsage::default(),
                _=tokio::time::sleep_until(deadline)=>TokenUsage::default(),
                (_,value)=read=>evidence(value,&mut context),
            };
            let outcome = if usage.has_observation() {
                "buffered_observed"
            } else {
                "buffered_unknown"
            };
            metrics::counter!("tokenswitch_openai_disconnect_receipts_total","outcome"=>outcome)
                .increment(1);
            context.stream_status = Some("client_cancelled".into());
            context.is_streaming = false;
            if !usage.has_observation() {
                context.failure_kind = Some("upstream_outcome_unknown".into());
                if let Some((measurement, observed)) = snapshot {
                    if let Some(estimate) = measurement.estimate(observed, 499, "client_cancelled")
                    {
                        context.usage_estimated = true;
                        context.usage_state = Some(UsageState::Missing);
                        usage = estimate;
                    }
                }
            }
            log_invocation_usage(
                &state,
                &stored,
                499,
                started.elapsed().as_millis(),
                model,
                usage,
                context,
            )
            .await;
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn receipt(chunks: Vec<Bytes>) -> Receipt {
        Receipt {
            inner: Box::pin(stream::iter(chunks.into_iter().map(Ok))),
            inspector: ResponsesSseInspector::with_repeat_guard(false),
            normalized: true,
            deadline: tokio::time::Instant::now() + Duration::from_secs(5),
            _memory: None,
            _slot: SLOTS.try_acquire().unwrap(),
        }
    }
    #[tokio::test]
    async fn openai_disconnect_reads_only_the_original_terminal_and_honors_byte_limit() {
        let event=Bytes::from_static(b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_a\",\"status\":\"completed\",\"usage\":{\"input_tokens\":8,\"output_tokens\":3,\"total_tokens\":11}}}\n\n");
        let mut drain = receipt(vec![event.slice(38..), Bytes::from_static(b"garbage")]);
        drain.inspector.push(&event[..38]).unwrap();
        let mut usage = StreamUsageAccumulator::new(InputTokenSemantics::Inclusive);
        assert_eq!(drain.read(&mut usage).await, "terminal");
        assert_eq!(usage.finish_with_status().usage.total_tokens, Some(11));
        let mut limited = receipt(vec![Bytes::from(vec![0; LIMIT + 1]), event]);
        let mut usage = StreamUsageAccumulator::default();
        assert_eq!(limited.read(&mut usage).await, "size_limit");
        assert!(usage.finish_with_status().usage.total_tokens.is_none());
    }
}

// The downstream document can be backed by an upstream SSE generation.
// Snapshot only counters while aggregating. Dropping this guard drops the
// read immediately; the optional Buffered owner remains the only drain.
type SharedProgress =
    std::sync::Arc<std::sync::Mutex<(crate::proxy::token_estimate::Measurement, TokenUsage)>>;

#[derive(Default)]
pub(super) struct Progress {
    snapshot: Option<SharedProgress>,
    pub measurement: crate::proxy::token_estimate::Measurement,
    pub usage: TokenUsage,
}
impl Progress {
    pub fn new(measurement: crate::proxy::token_estimate::Measurement) -> Self {
        Self {
            measurement,
            ..Default::default()
        }
    }
    pub fn share(&mut self) -> SharedProgress {
        self.snapshot.get_or_insert_with(Default::default).clone()
    }
    pub fn observe(&mut self, usage: &mut StreamUsageAccumulator, bytes: &[u8]) {
        self.usage = usage.push(bytes);
        self.measurement = usage.measurement;
        if let Some(snapshot) = &self.snapshot {
            if let Ok(mut saved) = snapshot.lock() {
                *saved = (self.measurement, self.usage);
            }
        }
    }
}
pub(super) struct AggregateGuard<'a> {
    pub progress: &'a mut Progress,
    pub owner: Option<(
        &'a ServerState,
        &'a StoredProvider,
        &'a UsageLogContext,
        &'a adapters::AdapterRequest,
        Instant,
    )>,
}
impl Drop for AggregateGuard<'_> {
    fn drop(&mut self) {
        let Some((state, stored, ctx, request, started)) = self.owner.take() else {
            return;
        };
        let Some(estimate) =
            self.progress
                .measurement
                .estimate(self.progress.usage, 499, "client_cancelled")
        else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut context = ctx.clone();
        context.usage_estimated = true;
        context.usage_state = Some(UsageState::Interrupted);
        context.stream_status = Some("client_cancelled".into());
        context.is_streaming = false;
        let model = model_metadata(request);
        let stored = stored.clone();
        let owner = state.clone();
        runtime.spawn(state.track_usage_finalizer(async move {
            log_invocation_usage(
                &owner,
                &stored,
                499,
                started.elapsed().as_millis(),
                model,
                estimate,
                context,
            )
            .await;
        }));
    }
}
