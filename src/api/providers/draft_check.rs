//! Connection check for a Bundle the editor has not saved yet.
//!
//! The check runs on the exact Provider that a save would commit, but leaves no
//! trace: no Provider write, no health record and no account state change.
//! Account-bound Families are verified through their account-scoped catalogs.

use super::*;
use crate::domain::providers::bundle::ProviderBundleWriteDraft;
use crate::domain::providers::runtime::RuntimeAuthRef;
use crate::proxy::provider_ops::{ProviderExecution, ProviderOperation};

const MODELS_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::api) enum DraftProbe {
    /// Read the upstream model directory. Consumes no model quota.
    #[default]
    Models,
    /// Send one short real model request.
    Request,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::api) struct ProviderBundleDraftCheckRequest {
    bundle: ProviderBundleWriteDraft,
    /// Limits the check to one App of the Bundle.
    #[serde(default)]
    app: Option<AppKind>,
    #[serde(default)]
    probe: DraftProbe,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ProviderBundleDraftCheck {
    probe: DraftProbeName,
    results: Vec<DraftSurfaceCheck>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum DraftProbeName {
    Models,
    Request,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DraftSurfaceCheck {
    app: AppKind,
    profile_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_reason: Option<crate::domain::health::ProbeFailureReason>,
    outcome: ProviderOperationOutcome,
    /// False when no upstream answered, e.g. a directory built into this
    /// Client. Such a result says nothing about the address or the Key.
    upstream_checked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_code: Option<u16>,
    latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    models: Vec<DraftCheckModel>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DraftCheckModel {
    id: String,
    upstream_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
}

pub(in crate::api) async fn check_provider_bundle_draft(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<ProviderBundleDraftCheckRequest>,
) -> Result<impl IntoResponse, ApiError> {
    require_session(&state, &headers).await?;
    require_provider_write_contract(&state, &headers)?;
    let result = Box::pin(check_draft(&state, input)).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

pub(in crate::api) async fn check_draft(
    state: &ServerState,
    input: ProviderBundleDraftCheckRequest,
) -> Result<ProviderBundleDraftCheck, ApiError> {
    let model = input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty());
    let mut executions = state
        .provider_bundle_draft_executions(&input.bundle)
        .await
        .map_err(ApiError::provider_write)?
        .map_err(map_provider_command_error)?;
    if let Some(app) = input.app {
        executions.retain(|execution| execution.stored.app == app);
    }
    if executions.is_empty() {
        return Err(ApiError::bad_request(
            "The Bundle draft has no enabled App to check",
        ));
    }
    let results = futures_util::future::join_all(
        executions
            .into_iter()
            .map(|execution| Box::pin(check_surface(state, execution, input.probe, model))),
    )
    .await;
    Ok(ProviderBundleDraftCheck {
        probe: match input.probe {
            DraftProbe::Models => DraftProbeName::Models,
            DraftProbe::Request => DraftProbeName::Request,
        },
        results,
    })
}

async fn check_surface(
    state: &ServerState,
    execution: ProviderExecution,
    probe: DraftProbe,
    model: Option<&str>,
) -> DraftSurfaceCheck {
    let mut result = DraftSurfaceCheck {
        app: execution.stored.app,
        profile_id: execution.plan.profile_id.to_string(),
        failure_reason: None,
        outcome: ProviderOperationOutcome::Unsupported,
        upstream_checked: false,
        status_code: None,
        latency_ms: 0,
        message: None,
        model: None,
        models: Vec::new(),
    };
    if matches!(
        execution.plan.auth_ref,
        RuntimeAuthRef::ManagedAccount { .. }
    ) {
        result.message = Some("Account Providers are checked through their account".into());
        return result;
    }
    let operation = match probe {
        DraftProbe::Models => ProviderOperation::Discovery,
        DraftProbe::Request => ProviderOperation::Test,
    };
    if let Err(error) = execution.ensure_operation_supported(operation) {
        result.message = Some(error.message);
        return result;
    }
    if let Some((outcome, message)) = provider_configuration_outcome(&execution) {
        result.outcome = outcome;
        result.message = Some(redact_provider_test_error(&message));
        return result;
    }
    let started = std::time::Instant::now();
    match probe {
        DraftProbe::Models => check_models(state, &execution, &mut result).await,
        DraftProbe::Request => check_request(state, execution, model, &mut result).await,
    }
    result.latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    result
}

async fn check_models(
    state: &ServerState,
    execution: &ProviderExecution,
    result: &mut DraftSurfaceCheck,
) {
    let timeout = execution.request_timeout().min(MODELS_TIMEOUT);
    // The provider audience keeps the upstream status, which tells a rejected
    // Key apart from an address without a model directory.
    let fetched = tokio::time::timeout(
        timeout,
        Box::pin(fetch_provider_catalog(
            state,
            execution,
            None,
            CatalogAudience::Draft,
        )),
    )
    .await;
    match fetched {
        Err(_) => {
            result.outcome = ProviderOperationOutcome::Timeout;
        }
        Ok(Err(error)) => {
            if crate::domain::usage::store::ResponseFailure::from_code(error.code).is_some() {
                result.outcome = ProviderOperationOutcome::Protocol;
                result.upstream_checked = true;
                result.failure_reason = Some(crate::domain::health::probe_failure_reason(
                    error.code, None,
                ));
                return;
            }
            let failure = http_catalog::classify(&error);
            result.outcome = failure.outcome;
            result.status_code = failure.status;
            result.upstream_checked = failure.status.is_some();
            result.message = Some(redact_provider_test_error(&error.message));
        }
        Ok(Ok(fetched)) => {
            result.outcome = ProviderOperationOutcome::Success;
            // Built-in directories answer without contacting the upstream.
            result.upstream_checked =
                !fetched.url.starts_with("registry://") && !fetched.url.starts_with("local://");
            result.models = fetched
                .models
                .into_iter()
                .map(|model| DraftCheckModel {
                    id: model.id,
                    upstream_model: model.upstream_model,
                    display_name: model.display_name,
                })
                .collect();
        }
    }
}

async fn check_request(
    state: &ServerState,
    execution: ProviderExecution,
    model: Option<&str>,
    result: &mut DraftSurfaceCheck,
) {
    let timeout = execution.request_timeout().min(REQUEST_TIMEOUT);
    let query = TestProviderQuery {
        app: execution.stored.app,
        network: Some(true),
        timeout_ms: u64::try_from(timeout.as_millis()).ok(),
        model: model.map(str::to_owned),
        test_prompt: Some(PROVIDER_MODEL_PROBE_PROMPT.to_owned()),
        stream: Some(false),
    };
    match Box::pin(test_provider_inner(state, execution, &query)).await {
        Ok(tested) => {
            if let Some(failure) = tested.invalid_response {
                result.failure_reason = Some(crate::domain::health::probe_failure_reason(
                    Some(failure.code()),
                    tested.network_status_code,
                ));
            } else if tested.network_stream_completed == Some(false)
                && matches!(tested.network_status_code, Some(200..=299))
            {
                result.failure_reason = Some(crate::domain::health::ProbeFailureReason::Incomplete);
            }
            result.outcome = tested.outcome;
            result.upstream_checked = tested.network_status_code.is_some();
            result.status_code = tested.network_status_code;
            result.model = Some(tested.actual_model.unwrap_or(tested.model));
            result.message = (!tested.ok).then(|| {
                redact_provider_test_error(&tested.network_error.unwrap_or(tested.message))
            });
        }
        Err(error) => {
            result.outcome = provider_test_outcome(
                true,
                Some(error.status.as_u16()),
                Some(error.message.as_str()),
            );
            result.message = Some(redact_provider_test_error(&error.message));
        }
    }
}
