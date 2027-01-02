//! 服务异常通知的设置接口，以及按首页口径收集每个服务的状态。
use super::*;

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::domain::providers::model::AppKind;
use crate::domain::providers::registry::{family_by_id, profile_by_id};
use crate::domain::providers::runtime::authoritative_managed_account;
use crate::domain::settings::service_alerts::{
    AlertChannel, AlertEvent, AlertMessage, AlertSendError, ServiceAlertView, ServiceProbe,
    ServiceStatus, Trouble,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveServiceAlerts {
    /// 不传就保留已存的地址。
    #[serde(default)]
    channel: Option<AlertChannel>,
    notify_quota: bool,
}

/// The Client owner only, and never while the workspace is rented out.
async fn require_alert_owner(state: &ServerState, headers: &HeaderMap) -> Result<(), ApiError> {
    let actor = require_web_admin_session(state, headers).await?;
    let owner = state.config.read().await.owner.email.clone();
    let allowed = match actor.source {
        crate::api::session::WebPrincipalSource::LocalOwner => true,
        crate::api::session::WebPrincipalSource::Router => owner
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(actor.user_email())),
        crate::api::session::WebPrincipalSource::LeaseTenant => false,
    };
    if !allowed || state.market_workspace.management_locked() {
        return Err(ApiError::forbidden(
            "only the Client owner can change this setting",
        ));
    }
    Ok(())
}

pub(crate) async fn read_service_alerts(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<ServiceAlertView, ApiError> {
    require_alert_owner(state, headers).await?;
    Ok(state.service_alerts_view().await)
}

pub(crate) async fn save_service_alerts(
    state: &ServerState,
    headers: &HeaderMap,
    value: Value,
) -> Result<ServiceAlertView, ApiError> {
    require_alert_owner(state, headers).await?;
    // Neither error may quote the submitted address.
    let invalid = || {
        let mut error = ApiError::bad_request("the notification address is not valid");
        error.code = Some("service_alert_address_invalid");
        error
    };
    let input: SaveServiceAlerts = serde_json::from_value(value).map_err(|_| invalid())?;
    state
        .configure_service_alerts(input.channel, input.notify_quota)
        .await
        .map_err(ApiError::internal)?
        .map_err(|_| invalid())
}

pub(crate) async fn disable_service_alerts(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<ServiceAlertView, ApiError> {
    require_alert_owner(state, headers).await?;
    state
        .disable_service_alerts()
        .await
        .map_err(ApiError::internal)
}

pub(crate) async fn test_service_alerts(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    require_alert_owner(state, headers).await?;
    let result: Result<(), AlertSendError> = state
        .send_service_alert(AlertEvent::Test, Vec::new())
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::bad_request("service alerts are not set up"))?;
    Ok(json!({
        "error": result.err(),
        "settings": state.service_alerts_view().await,
    }))
}

pub(crate) async fn alert_message(
    state: &ServerState,
    event: AlertEvent,
    services: Vec<crate::domain::settings::service_alerts::AlertService>,
) -> AlertMessage {
    let language = state.ui_settings.read().await.language().to_string();
    AlertMessage::new(
        event,
        services,
        &language,
        configured_client_url(state).await,
        now_ms(),
    )
}

/// 和首页同一份数据：近 24 小时的请求、最近一次检测、账号是否要重新登录。
pub(crate) async fn service_statuses(state: &ServerState) -> anyhow::Result<Vec<ServiceStatus>> {
    let bundles = state.provider_bundle_views().await?;
    let mut statuses = {
        let providers = state.providers.read().await;
        let accounts = state.accounts.read().await;
        let usage = state.usage.read().await;
        let stored = |app: AppKind, id: &str| {
            providers
                .providers
                .iter()
                .find(|item| item.app == app && item.provider.id == id)
        };
        bundles
            .into_iter()
            .map(|bundle| {
                let requires_login = bundle
                    .enabled_apps
                    .iter()
                    .filter_map(|app| bundle.surfaces.get(app))
                    .filter_map(|surface| stored(surface.app, &surface.provider.id))
                    .find_map(|item| authoritative_managed_account(item, &accounts))
                    .map(requires_reauthorization);
                // Same choice as `healthTarget` on the home page.
                let target = Some(bundle.test_app)
                    .filter(|app| {
                        bundle.enabled_apps.contains(app) && bundle.surfaces.contains_key(app)
                    })
                    .or_else(|| {
                        family_by_id(&bundle.family_id)
                            .and_then(|family| profile_by_id(family.credential_profile_id.as_str()))
                            .map(|profile| profile.app)
                    })
                    .and_then(|app| bundle.surfaces.get(&app))
                    .and_then(|surface| stored(surface.app, &surface.provider.id));
                let health = target.map(|item| {
                    web_current_health(item, &providers, &accounts, &usage.provider_health)
                });
                let mut last_good_ms = BTreeMap::new();
                let probe = health.and_then(|health| {
                    let checked_at_ms = health.checked_at_ms?;
                    if health.status.is_success() {
                        last_good_ms.insert(health.app, checked_at_ms);
                    }
                    Some(ServiceProbe {
                        app: health.app,
                        status: health.status,
                        support: health.probe_support,
                        confirmation_pending: health.confirmation_pending,
                        reason: crate::domain::health::probe_failure_reason(
                            health.error_category.as_deref(),
                            health.last_status_code,
                        )
                        .into(),
                        checked_at_ms,
                    })
                });
                ServiceStatus {
                    id: bundle.id,
                    name: bundle.name,
                    family_id: bundle.family_id,
                    enabled_apps: bundle.enabled_apps,
                    requires_login,
                    failing: Vec::new(),
                    probe,
                    last_good_ms,
                }
            })
            .collect::<Vec<_>>()
    };
    let (query, _) = usage_query(UsageQueryParams::default())
        .map_err(|_| anyhow::anyhow!("invalid service alert usage window"))?;
    let runtime = state.providers.read().await.runtime_index.clone();
    let rows = state
        .query_usage_report(move |usage| usage.query_provider_bundles(&query, &runtime))
        .await?;
    let mut surfaces = rows
        .into_iter()
        .map(|row| (row.bundle_id, row.surfaces))
        .collect::<BTreeMap<_, _>>();
    for status in &mut statuses {
        for surface in surfaces.remove(&status.id).unwrap_or_default() {
            if let Some(good) = surface.last_good_ms {
                let latest = status.last_good_ms.entry(surface.app).or_insert(good);
                *latest = good.max(*latest);
            }
            if let Some(failing) = surface.failing {
                status.failing.push(Trouble {
                    reason: failing.reason.into(),
                    app: Some(surface.app),
                    since_ms: failing.since_ms,
                });
            }
        }
    }
    Ok(statuses)
}
