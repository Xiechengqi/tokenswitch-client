use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::Deserialize;

use super::*;
use crate::domain::providers::bundle::{bundle_family_id, surface_enabled};
use crate::domain::providers::registry::{
    family_by_id, profile_by_id, provider_registry, AuthScheme, CreationPolicy, CredentialPolicy,
    DriverBinding, ModelPolicyKind, OperationSupport, ProfileVisibility,
};
use crate::state::provider_model_menu::{
    model_menu_cache_key, CachedModelMenu, ModelMenuCatalog, ModelMenuItem,
    MODEL_MENU_REFRESH_COALESCE, MODEL_MENU_TTL,
};

const MENU_TIMEOUT: Duration = Duration::from_secs(15);
const MODEL_MENU_INCOMPLETE: &str = "oauth_model_menu_incomplete";
const CODEX_MANIFEST_URL: &str = "https://chatgpt.com/backend-api/codex/models";
const CLAUDE_MODELS_URL: &str = "https://api.anthropic.com/v1/models";
const MAX_MENU_ROWS: usize = 2048;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedSurface {
    app: AppKind,
    provider_id: String,
    provider_revision: u64,
    runtime_fingerprint: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MenuScope {
    family_id: String,
    account_id: String,
    auth_identity_generation: u64,
    #[serde(default)]
    saved: Vec<SavedSurface>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MenuRequest {
    scope: MenuScope,
    #[serde(default)]
    force_refresh: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SurfaceCatalog<'a> {
    request: Option<Vec<&'a ModelMenuItem>>,
    fixed: Option<Vec<&'a ModelMenuItem>>,
    test: Option<Vec<&'a ModelMenuItem>>,
    diagnostic: Vec<&'a ModelMenuItem>,
}

struct MenuSurface {
    profile_id: &'static str,
    request: bool,
    fixed: bool,
    test: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionCatalog {
    source: &'static str,
    claude_code_version: &'static str,
    wire_profile_id: &'static str,
    fetched_at_ms: i64,
}

fn active_menu_surfaces(
    family_id: &str,
) -> Result<(ProviderType, BTreeMap<AppKind, MenuSurface>), ApiError> {
    let family =
        family_by_id(family_id).ok_or_else(|| ApiError::bad_request("Unknown Provider Family"))?;
    let credential = profile_by_id(family.credential_profile_id.as_str())
        .ok_or_else(|| ApiError::bad_request("Unknown credential Profile"))?;
    let CredentialPolicy::ManagedAccount {
        account_provider_type,
    } = credential.credential_policy
    else {
        return Err(ApiError::bad_request(
            "Model menu requires a managed OAuth account",
        ));
    };
    if let Some(error) = proxy::ProxyError::retired_provider(account_provider_type) {
        return Err(ApiError::proxy(error));
    }
    let mut surfaces = BTreeMap::new();
    for s in &family.surfaces {
        let Some(profile) = profile_by_id(s.profile_id.as_str()).filter(|p| {
            p.creation_policy == CreationPolicy::CreateAllowed
                && p.visibility == ProfileVisibility::Visible
                && p.compatibility_provider_type == Some(account_provider_type)
        }) else {
            continue;
        };
        let DriverBinding::Fixed { driver_id } = &profile.driver_binding else {
            continue;
        };
        let Some(driver) = provider_registry()
            .drivers
            .iter()
            .find(|d| &d.driver_id == driver_id)
            .filter(|driver| driver.accepted_auth_schemes.contains(&AuthScheme::OAuth))
        else {
            continue;
        };
        if driver.operations.discovery != OperationSupport::Supported
            && account_provider_type != ProviderType::TraeIntl
        {
            continue;
        }
        surfaces.insert(
            s.app,
            MenuSurface {
                profile_id: profile.profile_id.as_str(),
                request: profile.allows_model_policy(ModelPolicyKind::Passthrough),
                fixed: profile.allows_model_policy(ModelPolicyKind::Single),
                test: driver.operations.test == OperationSupport::Supported,
            },
        );
    }
    if surfaces.is_empty() || account_provider_type == ProviderType::DeepSeekAccount {
        return Err(ApiError::bad_request("This Family has no OAuth model menu"));
    }
    Ok((account_provider_type, surfaces))
}

async fn check_saved_surfaces(
    state: &ServerState,
    scope: &MenuScope,
    provider_type: ProviderType,
    surfaces: &BTreeMap<AppKind, MenuSurface>,
) -> Result<(), ApiError> {
    if scope.saved.is_empty() {
        return Ok(());
    }
    let providers = state.providers.read().await;
    let mut apps = BTreeSet::new();
    for saved in &scope.saved {
        let spec = surfaces
            .get(&saved.app)
            .filter(|_| apps.insert(saved.app))
            .ok_or_else(|| ApiError::bad_request("Invalid saved model menu Surface"))?;
        let stored = providers.providers.iter().find(|stored| {
            stored.app == saved.app
                && stored.provider.id == saved.provider_id
                && stored.provider_type == provider_type
                && surface_enabled(&stored.provider)
                && bundle_family_id(&stored.provider).is_none_or(|family| family == scope.family_id)
        });
        let plan = stored.and_then(|_| providers.runtime_plan(saved.app, &saved.provider_id));
        if !plan.as_ref().is_some_and(|plan| {
            plan.profile_id.as_str() == spec.profile_id
                && plan.provider_revision == saved.provider_revision
                && plan.runtime_fingerprint == saved.runtime_fingerprint
                && plan.auth_ref
                    == RuntimeAuthRef::ManagedAccount {
                        account_id: scope.account_id.clone(),
                        expected_provider_type: provider_type,
                        auth_identity_generation: scope.auth_identity_generation,
                    }
        }) {
            return Err(ApiError::conflict("Saved model menu binding changed"));
        }
    }
    Ok(())
}

pub(in crate::api) async fn web_fetch_oauth_model_menu(
    state: &ServerState,
    args: Value,
) -> Result<Value, ApiError> {
    let MenuRequest {
        scope,
        force_refresh,
    } = serde_json::from_value(args).map_err(ApiError::bad_request)?;
    if scope.account_id.is_empty() || scope.account_id.len() > 256 || scope.saved.len() > 3 {
        return Err(ApiError::bad_request("Invalid model menu account scope"));
    }
    let (provider_type, surfaces) = active_menu_surfaces(&scope.family_id)?;
    check_saved_surfaces(state, &scope, provider_type, &surfaces).await?;
    let identity = AccountIdentity::load(
        state,
        provider_type,
        &scope.account_id,
        scope.auth_identity_generation,
    )
    .await?;
    let result = tokio::time::timeout(
        MENU_TIMEOUT,
        read_model_menu(state, &identity, force_refresh),
    )
    .await
    .unwrap_or_else(|_| {
        Err(ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "Model catalog timed out",
        ))
    });
    check_saved_surfaces(state, &scope, provider_type, &surfaces).await?;
    let account = identity.current(state).await?;
    if let Ok(snapshot) = &result {
        ensure_menu_snapshot_current(&account, identity.incarnation, snapshot)?;
        remember_menu(state, &identity, &snapshot.catalog).await;
    }
    let (suggestions, suggestion_catalog) = (provider_type == ProviderType::ClaudeOAuth
        && result.as_ref().is_err_and(|error| {
            error.status == StatusCode::NOT_IMPLEMENTED
                || error.code == Some("claude_catalog_transient")
        }))
    .then(claude_suggestions)
    .unzip();
    let suggestions = suggestions.unwrap_or_default();
    let (status, catalog) = match &result {
        Ok(snapshot) => {
            let catalog = &snapshot.catalog;
            let status = if catalog.diagnostic {
                "diagnostic"
            } else if catalog.stale {
                "stale"
            } else if catalog.source_empty {
                "empty"
            } else {
                "ready"
            };
            (status, Some(catalog))
        }
        Err(error) if error.status == StatusCode::CONFLICT => {
            return Err(ApiError::conflict("Model catalog binding changed"))
        }
        Err(error)
            if matches!(
                error.status,
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) =>
        {
            ("auth_failed", None)
        }
        Err(error) if error.status == StatusCode::TOO_MANY_REQUESTS => ("rate_limited", None),
        Err(error) if error.code == Some(MODEL_MENU_INCOMPLETE) => ("incomplete", None),
        Err(_) if !suggestions.is_empty() => ("suggestions", None),
        Err(error) if error.status == StatusCode::NOT_IMPLEMENTED => ("unsupported", None),
        Err(_) => ("unavailable", None),
    };
    let items = catalog.map(|c| c.items.as_slice()).unwrap_or_default();
    let mut apps = BTreeMap::new();
    for (app, spec) in surfaces {
        let mut verified = BTreeSet::new();
        if let Ok(snapshot) = &result {
            if snapshot.catalog.diagnostic {
                verified = state
                    .provider_model_menus
                    .verified_trae_models(&snapshot.key, app, items)
                    .await;
            }
        }
        let selectable = || {
            items
                .iter()
                .filter(|item| {
                    match item.note {
                        Some("not_selectable" | "interactions_unsupported") => return false,
                        Some("directory_only") => {
                            return verified.contains(item.upstream_model.as_str())
                        }
                        _ => {}
                    }
                    item.apps.as_ref().is_none_or(|apps| apps.contains(&app))
                })
                .collect::<Vec<_>>()
        };
        apps.insert(
            app,
            SurfaceCatalog {
                request: spec.request.then(selectable),
                fixed: spec.fixed.then(selectable),
                test: spec.test.then(selectable),
                diagnostic: items
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.note,
                            Some("directory_only" | "not_selectable" | "interactions_unsupported")
                        ) && !verified.contains(item.upstream_model.as_str())
                    })
                    .collect(),
            },
        );
    }
    Ok(json!({
        "scope": scope,
        "status": status,
        "source": catalog.map(|c| c.source),
        "fetchedAtMs": catalog.and_then(|c| c.fetched_at_ms),
        "apps": apps,
        "suggestions": suggestions,
        "suggestionCatalog": suggestion_catalog,
    }))
}

struct AccountIdentity {
    provider_type: ProviderType,
    id: String,
    generation: u64,
    incarnation: u64,
}

impl AccountIdentity {
    async fn load(
        state: &ServerState,
        provider_type: ProviderType,
        id: &str,
        generation: u64,
    ) -> Result<Self, ApiError> {
        let (account, incarnation) = state
            .find_account_for_provider_with_incarnation(provider_type, id)
            .await
            .filter(|(account, _)| account.auth_identity_generation == generation)
            .ok_or_else(|| ApiError::conflict("Model catalog account binding changed"))?;
        Ok(Self {
            provider_type,
            id: account.id,
            generation,
            incarnation,
        })
    }

    async fn current(&self, state: &ServerState) -> Result<Account, ApiError> {
        state
            .find_account_for_provider_with_incarnation(self.provider_type, &self.id)
            .await
            .filter(|(account, incarnation)| {
                *incarnation == self.incarnation
                    && account.auth_identity_generation == self.generation
            })
            .map(|(account, _)| account)
            .ok_or_else(|| ApiError::conflict("Model catalog account binding changed"))
    }
}

fn scope_version(provider_type: ProviderType) -> String {
    match provider_type {
        ProviderType::CodexOAuth => crate::codex_identity::configured_version(),
        ProviderType::GrokOAuth => crate::domain::grok_cli::grok_cli_version().to_string(),
        ProviderType::KiroOAuth => format!(
            "{:?}",
            crate::domain::providers::kiro::KiroApiDomain::configured().ok()
        ),
        _ => String::new(),
    }
}

fn ensure_menu_snapshot_current(
    account: &Account,
    incarnation: u64,
    snapshot: &CachedModelMenu,
) -> Result<(), ApiError> {
    if account.needs_relogin
        || model_menu_cache_key(account, incarnation, &scope_version(account.provider_type))
            != snapshot.key
    {
        return Err(ApiError::conflict("Model catalog request identity changed"));
    }
    Ok(())
}

async fn read_model_menu(
    state: &ServerState,
    identity: &AccountIdentity,
    force_refresh: bool,
) -> Result<Arc<CachedModelMenu>, ApiError> {
    if state.credential_persistence_degraded() {
        return Err(menu_unavailable(
            "Managed credentials are waiting for durable persistence",
        ));
    }
    if (identity.provider_type == ProviderType::ClaudeOAuth
        && std::env::var("TOKENSWITCH_CLAUDE_OAUTH_MODEL_MENU")
            .is_ok_and(|v| matches!(v.as_str(), "0" | "false" | "off")))
        || (identity.provider_type == ProviderType::TraeIntl
            && std::env::var("TOKENSWITCH_TRAE_INTL_MODEL_MENU").is_ok_and(|value| value == "0"))
    {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "Live catalog rollout is disabled",
        ));
    }
    let cache = &state.provider_model_menus;
    let version = scope_version(identity.provider_type);
    let account = identity.current(state).await?;
    if matches!(
        identity.provider_type,
        ProviderType::MuseOAuth | ProviderType::MuseWeb
    ) {
        if account.needs_relogin {
            return Err(ApiError::unauthorized("Muse account requires login"));
        }
        let now = crate::infra::time::now_ms() as i64;
        let policy = crate::domain::providers::runtime::RuntimeModelPolicy::Passthrough {
            request_filter: None,
        };
        let ids = if identity.provider_type == ProviderType::MuseWeb {
            crate::domain::muse::WEB_MODELS.to_vec()
        } else {
            crate::domain::muse::account_catalog(&account, &policy, now)
        };
        let items = ids
            .into_iter()
            .filter(|id| crate::domain::muse::available(&account, id, now))
            .map(|id| {
                let mut row = ModelMenuItem::new(id.into(), None);
                if !crate::domain::muse::observed_supported(&account, id, now) {
                    row.note = Some("reference");
                }
                row
            })
            .collect();
        let mut catalog = ModelMenuCatalog::observed(items, "muse_reference_catalog");
        catalog.fetched_at_ms = None;
        return cache
            .insert(
                model_menu_cache_key(&account, identity.incarnation, &version),
                catalog,
            )
            .await
            .ok_or_else(|| menu_unavailable("Model catalog capacity is exhausted"));
    }
    let refresh_here = identity.provider_type != ProviderType::GitHubCopilot
        && identity.provider_type != ProviderType::DevinOAuth
        && !identity.provider_type.is_buddy_oauth();
    if refresh_here {
        state
            .refresh_model_menu_account(&account, identity.incarnation, false)
            .await
            .map_err(map_managed_account_refresh_error)?;
    }
    for attempt in 0..2 {
        let account = identity.current(state).await?;
        if account.needs_relogin {
            return Err(ApiError::unauthorized(
                "Model catalog account requires login",
            ));
        }
        let key = model_menu_cache_key(&account, identity.incarnation, &version);
        // The Buddy preview cache already owns freshness, revocation and
        // coalescing. A second menu TTL could revive an invalidated snapshot.
        if account.provider_type.is_buddy_oauth() {
            let provider = account.provider_type;
            let catalog = match state
                .prepare_buddy_account_catalog(
                    provider,
                    &account.id,
                    account.auth_identity_generation,
                    MENU_TIMEOUT,
                    force_refresh && attempt == 0,
                )
                .await
            {
                Ok(catalog) => catalog,
                Err(crate::state::CodeBuddyRuntimeError::Upstream {
                    rejected: Some(rejected),
                    ..
                }) if attempt == 0 && rejected.incarnation == identity.incarnation => {
                    state
                        .refresh_rejected_buddy_credential(
                            provider,
                            &account.id,
                            account.auth_identity_generation,
                            rejected,
                        )
                        .await
                        .map_err(map_managed_account_refresh_error)?;
                    continue;
                }
                Err(error) => return Err(buddy_management_api_error(error, provider)),
            };
            let current = identity.current(state).await?;
            if current.needs_relogin
                || model_menu_cache_key(&current, identity.incarnation, &version) != key
            {
                continue;
            }
            let mut menu = buddy_model_menu(provider, &catalog);
            validate_menu_items(&mut menu.items)?;
            return cache
                .insert(key, menu)
                .await
                .ok_or_else(|| menu_unavailable("Model catalog capacity is exhausted"));
        }
        let before = cache.get(&key).await;
        if !force_refresh {
            if let Some(snapshot) = before.as_ref().filter(|snapshot| {
                snapshot.checked_at.elapsed() < MODEL_MENU_TTL && !snapshot.catalog.stale
            }) {
                return Ok(snapshot.clone());
            }
        }
        let _flight = cache
            .lock(&key)
            .await
            .ok_or_else(|| menu_unavailable("Model catalog capacity is exhausted"))?;
        let current = identity.current(state).await?;
        if model_menu_cache_key(&current, identity.incarnation, &version) != key {
            continue;
        }
        let previous = cache.get(&key).await;
        if let Some(snapshot) = &previous {
            let coalesced = before
                .as_ref()
                .is_none_or(|before| !Arc::ptr_eq(before, snapshot));
            if snapshot.checked_at.elapsed() < MODEL_MENU_REFRESH_COALESCE
                || (coalesced && snapshot.checked_at.elapsed() < MODEL_MENU_TTL)
            {
                return Ok(snapshot.clone());
            }
        }
        let fetched = fetch_account_catalog(
            state,
            &account,
            identity.incarnation,
            &version,
            previous.as_deref(),
        )
        .await;
        let current = identity.current(state).await?;
        if current.needs_relogin
            || model_menu_cache_key(&current, identity.incarnation, &version) != key
        {
            continue;
        }
        match fetched.and_then(|mut catalog| {
            validate_menu_items(&mut catalog.items)?;
            Ok(catalog)
        }) {
            Ok(catalog) => {
                return cache
                    .insert(key, catalog)
                    .await
                    .ok_or_else(|| menu_unavailable("Model catalog capacity is exhausted"));
            }
            Err(error)
                if matches!(
                    error.status,
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
                ) =>
            {
                cache.remove(&key).await;
                if attempt == 0
                    && error.status == StatusCode::UNAUTHORIZED
                    && refresh_here
                    && account
                        .refresh_token
                        .as_deref()
                        .is_some_and(|token| !token.trim().is_empty())
                {
                    state
                        .refresh_model_menu_account(&account, identity.incarnation, true)
                        .await
                        .map_err(map_managed_account_refresh_error)?;
                    continue;
                }
                return Err(error);
            }
            Err(error) => {
                // A failed force refresh cannot leave an earlier success eligible as fresh.
                if account.provider_type == ProviderType::ClaudeOAuth {
                    cache.remove(&key).await;
                }
                if error.code == Some("claude_catalog_transient") {
                    if let Some(last) =
                        previous.filter(|s| s.checked_at.elapsed() < Duration::from_secs(300))
                    {
                        let mut stale = last.catalog.clone();
                        stale.stale = true;
                        return cache.snapshot(key, stale).ok_or_else(|| {
                            menu_unavailable("Model catalog capacity is exhausted")
                        });
                    }
                }
                if error.code == Some(MODEL_MENU_INCOMPLETE)
                    || error.status == StatusCode::NOT_IMPLEMENTED
                {
                    cache.remove(&key).await;
                }
                return Err(error);
            }
        }
    }
    Err(ApiError::conflict("Model catalog request identity changed"))
}

fn menu_unavailable(message: &str) -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, message)
}

fn menu_incomplete() -> ApiError {
    let mut error = ApiError::bad_gateway("Incomplete model catalog");
    error.code = Some(MODEL_MENU_INCOMPLETE);
    error
}

fn access_token(account: &Account) -> Result<&str, ApiError> {
    account
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ApiError::unauthorized("Account has no usable access token"))
}

fn upstream_error(status: Option<reqwest::StatusCode>) -> ApiError {
    let status = match status {
        Some(
            status @ (StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::SERVICE_UNAVAILABLE),
        ) => status,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::new(status, "Account model catalog request failed")
}

fn valid_model_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && id.trim() == id && !id.chars().any(char::is_control)
}

fn validate_menu_items(items: &mut [ModelMenuItem]) -> Result<(), ApiError> {
    if items.len() > MAX_MENU_ROWS {
        return Err(menu_incomplete());
    }
    let mut ids = BTreeSet::new();
    for item in items {
        if !valid_model_id(&item.id)
            || !valid_model_id(&item.upstream_model)
            || !ids.insert(&item.id)
        {
            return Err(menu_incomplete());
        }
        item.display_name = item
            .display_name
            .take()
            .map(|label| {
                label
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(160)
                    .collect::<String>()
            })
            .filter(|label| !label.trim().is_empty());
    }
    Ok(())
}

fn buddy_model_menu(
    provider: ProviderType,
    catalog: &crate::proxy::codebuddy_runtime::CodeBuddyModelCatalog,
) -> ModelMenuCatalog {
    let mut rows: Vec<_> = buddy_catalog_models(provider, catalog)
        .into_iter()
        .map(|row| {
            let selectable = row
                .raw
                .pointer("/capabilities/selectable")
                .and_then(Value::as_bool)
                == Some(true);
            let mut item = as_menu_item(row);
            if !selectable {
                item.note = Some("not_selectable");
            }
            item
        })
        .collect();
    if let Some(excluded) = catalog
        .discovery
        .as_ref()
        .and_then(|d| d["rows"].as_array())
    {
        rows.extend(excluded.iter().filter_map(|row| {
            let mut item = ModelMenuItem::new(
                row["id"].as_str()?.to_owned(),
                row["displayName"].as_str().map(str::to_owned),
            );
            item.note = Some("not_selectable");
            Some(item)
        }));
    }
    let mut menu = ModelMenuCatalog::observed(
        rows,
        if provider == ProviderType::WorkBuddyOAuth {
            "workbuddy_live_model_catalog"
        } else {
            "codebuddy_live_model_catalog"
        },
    );
    menu.stale = catalog.stale;
    menu.fetched_at_ms = Some(catalog.fetched_at_ms);
    menu
}

fn as_menu_item(row: FetchedProviderModel) -> ModelMenuItem {
    let mut item = ModelMenuItem::new(row.id, row.display_name);
    item.upstream_model = row.upstream_model;
    item
}

async fn fetch_account_catalog(
    state: &ServerState,
    account: &Account,
    incarnation: u64,
    version: &str,
    previous: Option<&CachedModelMenu>,
) -> Result<ModelMenuCatalog, ApiError> {
    use crate::clients::oauth::{amazon_q_runtime, grok_models, kiro_runtime, qoder, trae};
    let http = state.http_client().await;
    match account.provider_type {
        ProviderType::ClaudeOAuth => {
            #[cfg(not(test))]
            let endpoint = CLAUDE_MODELS_URL;
            #[cfg(test)]
            let endpoint = account
                .raw
                .as_ref()
                .and_then(|v| v["testClaudeModelsUrl"].as_str())
                .ok_or_else(|| menu_unavailable("Claude fixture needs a local directory"))?;
            tokio::time::timeout(
                Duration::from_secs(12),
                read_claude_catalog(&state.web_session_http_client().await, account, endpoint),
            )
            .await
            .unwrap_or_else(|_| {
                let mut err = menu_unavailable("Claude model directory timed out");
                err.code = Some("claude_catalog_transient");
                Err(err)
            })
        }
        ProviderType::CodexOAuth => {
            let endpoint = CODEX_MANIFEST_URL;
            #[cfg(test)]
            let endpoint = account
                .raw
                .as_ref()
                .and_then(|raw| raw["testCodexModelsUrl"].as_str())
                .unwrap_or(endpoint);
            read_codex_catalog(
                &state.web_session_http_client().await,
                account,
                version,
                previous,
                endpoint,
            )
            .await
        }
        ProviderType::GrokOAuth => {
            let scope = grok_models::GrokModelCatalogScope {
                app: "editor".into(),
                provider_id: "account-preview".into(),
                provider_revision: 0,
                runtime_fingerprint: version.into(),
                account_id: account.id.clone(),
                account_incarnation: incarnation,
                auth_identity_generation: account.auth_identity_generation,
                token_refresh_generation: account.token_refresh_generation,
                request_identity_fingerprint: grok_models::request_identity_fingerprint(account)
                    .ok_or_else(|| ApiError::unauthorized("Grok access token is unavailable"))?,
            };
            let catalog = grok_models::refresh_model_menu(
                &http,
                &scope,
                access_token(account)?,
                MENU_TIMEOUT,
            )
            .await
            .map_err(grok_model_catalog_error_to_api_error)?;
            let source_empty = catalog.models.is_empty();
            let models = catalog
                .models
                .into_iter()
                .filter(|id| {
                    !crate::domain::providers::model_routing::grok_requires_explicit_model_selection(id) && matches!(
                        grok_catalog_family(id, catalog.capabilities.get(id)),
                        "text" | "build_text"
                    )
                })
                .map(|id| ModelMenuItem::new(id, None))
                .collect();
            let mut response = ModelMenuCatalog::observed(models, "grok_build_models");
            response.source_empty = source_empty;
            response.fetched_at_ms = catalog.fetched_at_ms;
            response.stale = catalog.stale;
            Ok(response)
        }
        ProviderType::KiroOAuth => {
            let models = kiro_runtime::fetch_account_models(&http, account, MENU_TIMEOUT)
                .await
                .map_err(|error| {
                    if matches!(
                        error.status,
                        Some(
                            StatusCode::UNAUTHORIZED
                                | StatusCode::FORBIDDEN
                                | StatusCode::TOO_MANY_REQUESTS
                        )
                    ) {
                        upstream_error(error.status)
                    } else if error.later_page_failure
                        || error.message.starts_with("incomplete Kiro catalog")
                    {
                        menu_incomplete()
                    } else {
                        upstream_error(error.status)
                    }
                })?;
            Ok(ModelMenuCatalog::observed(
                models
                    .into_iter()
                    .map(|m| ModelMenuItem {
                        note: m.capabilities.effort_policy(),
                        kiro: Some(m.capabilities),
                        ..ModelMenuItem::new(m.model_id, m.display_name)
                    })
                    .collect(),
                "kiro_list_available_models",
            ))
        }
        ProviderType::AmazonQOAuth => {
            let catalog = amazon_q_runtime::fetch_account_models(&http, account, MENU_TIMEOUT)
                .await
                .map_err(|error| {
                    if error.status.is_none() && error.message.contains("catalog") {
                        menu_incomplete()
                    } else {
                        upstream_error(error.status)
                    }
                })?;
            let models = catalog
                .descriptors
                .iter()
                .map(|model| {
                    let mut item =
                        ModelMenuItem::new(model.model_id.clone(), model.display_name.clone());
                    item.upstream_default =
                        catalog.default_model_id.as_deref() == Some(&model.model_id);
                    item
                })
                .collect();
            Ok(ModelMenuCatalog::observed(
                models,
                "amazon_q_list_available_models",
            ))
        }
        ProviderType::GitHubCopilot => read_copilot_catalog(state, account).await,
        ProviderType::KimiCode => {
            let device =
                crate::domain::kimi_cli::device_identity_from_profile(account.profile.as_ref())
                    .ok_or_else(|| {
                        ApiError::bad_request("Kimi account device identity is missing")
                    })?;
            let fetched = proxy::kimi_runtime::fetch_kimi_models(
                &http,
                crate::domain::kimi_cli::KIMI_MODELS_URL,
                access_token(account)?,
                &device,
                MENU_TIMEOUT,
            )
            .await
            .map_err(|error| {
                if error.incomplete {
                    menu_incomplete()
                } else if error.capacity_rejected {
                    menu_unavailable("Kimi model catalog capacity is exhausted")
                } else {
                    upstream_error(error.status)
                }
            })?;
            let models = fetched
                .models
                .iter()
                .map(|model| {
                    let label = model
                        .raw
                        .get("displayName")
                        .or_else(|| model.raw.get("display_name"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    ModelMenuItem {
                        kimi: Some(Box::new(model.capabilities())),
                        ..ModelMenuItem::new(model.id.clone(), label)
                    }
                })
                .collect();
            Ok(ModelMenuCatalog::observed(models, "kimi_coding_models"))
        }
        ProviderType::QoderCosy => {
            let profile =
                crate::domain::qoder::QoderAccountProfile::parse(account.profile.as_ref())
                    .map_err(ApiError::bad_request)?;
            let session = state
                .prepare_qoder_catalog_session(account, &profile)
                .await
                .map_err(qoder_runtime_api_error)?;
            let value = qoder::fetch_model_catalog(
                &http,
                &session.gateway_base_url,
                &session.session,
                MENU_TIMEOUT,
            )
            .await
            .map_err(|error| upstream_error(Some(error.upstream_status.unwrap_or(error.status))))?;
            let catalog = proxy::qoder_runtime::parse_qoder_model_catalog(&value, profile.site)
                .map_err(|_| menu_incomplete())?;
            let models = catalog
                .public_models(profile.site)
                .into_iter()
                .map(|model| {
                    let mut item = ModelMenuItem::new(model.id, model.route.display_name);
                    item.upstream_model = model.route.model_key;
                    item
                })
                .collect();
            Ok(ModelMenuCatalog::observed(models, QODER_CATALOG_SOURCE))
        }
        ProviderType::DevinOAuth => {
            let runtime = state
                .prepare_devin_account(
                    &account.id,
                    account.auth_identity_generation,
                    MENU_TIMEOUT,
                    true,
                )
                .await
                .map_err(ApiError::proxy)?;
            if !state.devin_account_is_current(&runtime.version).await {
                return Err(ApiError::conflict(
                    "Devin account changed during model discovery",
                ));
            }
            let mut response = ModelMenuCatalog::observed(
                runtime
                    .catalog
                    .models()
                    .flat_map(|model| {
                        model.exact_uids().map(|(id, effort)| {
                            let label = effort.map_or_else(
                                || model.label.clone(),
                                |effort| format!("{} · {effort}", model.label),
                            );
                            let mut item = ModelMenuItem::new(id.to_string(), Some(label));
                            if model.uid(None).ok() == Some(id) {
                                item.note = Some(model.default_source());
                                item.upstream_default = model.default_effort().is_none();
                            }
                            item
                        })
                    })
                    .collect(),
                runtime.catalog.source,
            );
            response.stale = runtime.catalog.stale();
            response.fetched_at_ms = runtime.catalog.observed_at_ms;
            if response.fetched_at_ms.is_none() {
                return Err(menu_unavailable(
                    "Devin account model catalog is unavailable",
                ));
            }
            Ok(response)
        }
        ProviderType::TraeSolo | ProviderType::TraeRaw => {
            let value = trae::fetch_model_sources(&http, account, MENU_TIMEOUT)
                .await
                .map_err(|error| upstream_error(Some(error.status)))?;
            let catalog = proxy::trae_runtime::parse_sources(
                value,
                account.provider_type == ProviderType::TraeRaw,
            )
            .map_err(|_| menu_incomplete())?;
            let rows = catalog
                .enabled_models
                .into_iter()
                .map(|id| {
                    let label = catalog
                        .capabilities
                        .get(&id)
                        .map(|capability| capability.display_name.clone());
                    ModelMenuItem::new(id, label)
                })
                .collect();
            Ok(ModelMenuCatalog::observed(rows, "trae_live_model_catalog"))
        }
        ProviderType::TraeIntl => {
            let rows = trae::fetch_intl_advisory_models(
                &state.web_session_http_client().await,
                account,
                MENU_TIMEOUT,
            )
            .await
            .map_err(|error| {
                if error.upstream_status.is_none()
                    && error.terminal
                    && error.status == StatusCode::BAD_GATEWAY
                {
                    menu_incomplete()
                } else {
                    upstream_error(Some(error.status))
                }
            })?;
            let models = rows
                .into_iter()
                .map(|row| {
                    let mut item = ModelMenuItem::new(row.name, row.display_name);
                    item.note = Some(if row.chat && !row.unavailable {
                        "directory_only"
                    } else {
                        "not_selectable"
                    });
                    item
                })
                .collect();
            let mut result = ModelMenuCatalog::observed(models, "trae_intl_diagnostic_models");
            result.diagnostic = true;
            Ok(result)
        }
        _ => Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "Model menu is unavailable for this driver",
        )),
    }
}

async fn read_copilot_catalog(
    state: &ServerState,
    account: &Account,
) -> Result<ModelMenuCatalog, ApiError> {
    use crate::domain::accounts::copilot::CopilotEndpoint;
    let catalog = state
        .copilot_model_menu_catalog(
            &account.id,
            account.auth_identity_generation,
            MENU_TIMEOUT,
            true,
            #[cfg(test)]
            None,
        )
        .await
        .map_err(copilot_model_catalog_error_to_api_error)?;
    let rows = catalog
        .descriptors
        .iter()
        .map(|model| {
            let mut item = ModelMenuItem::new(model.model_id.clone(), model.display_name.clone());
            item.apps = Some(
                [
                    (AppKind::Claude, CopilotEndpoint::Messages),
                    (AppKind::Codex, CopilotEndpoint::Responses),
                ]
                .into_iter()
                .filter(|(_, preferred)| {
                    CopilotEndpoint::select(&model.supported_endpoints, *preferred).is_ok()
                })
                .map(|(app, _)| app)
                .collect(),
            );
            if !model.restricted_to.is_empty() && catalog.account_tier.is_none() {
                item.note = Some("plan_unverified");
            }
            item
        })
        .chain(catalog.interactions_only.iter().map(|model| {
            let mut item = ModelMenuItem::new(model.model_id.clone(), model.display_name.clone());
            item.note = Some("interactions_unsupported");
            item.apps = Some(Vec::new());
            item
        }))
        .collect();
    let mut response = ModelMenuCatalog::observed(rows, "copilot_models_api");
    response.stale = catalog.stale;
    response.fetched_at_ms = catalog.fetched_at_ms;
    Ok(response)
}

fn claude_suggestions() -> (Vec<ModelMenuItem>, SuggestionCatalog) {
    let catalog = crate::clients::oauth::claude_models::static_claude_model_catalog();
    let metadata = SuggestionCatalog {
        source: catalog.source,
        claude_code_version: catalog.claude_code_version,
        wire_profile_id: catalog.wire_profile_id,
        fetched_at_ms: catalog.fetched_at_ms,
    };
    let suggestions = catalog
        .models
        .into_iter()
        .map(|id| ModelMenuItem::new(id, None))
        .collect();
    (suggestions, metadata)
}

async fn read_claude_catalog(
    http: &reqwest::Client,
    account: &Account,
    endpoint: &str,
) -> Result<ModelMenuCatalog, ApiError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        format!("Bearer {}", access_token(account)?)
            .parse()
            .map_err(|_| ApiError::unauthorized("Claude access token is invalid"))?,
    );
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static("oauth-2025-04-20"),
    );
    headers.insert("accept", HeaderValue::from_static("application/json"));
    let rows = http_catalog::read_pages(
        http,
        endpoint,
        &headers,
        http_catalog::CatalogWire::ClaudeOAuth,
    )
    .await
    .map_err(|error| {
        if !error.incomplete
            && matches!(
                error.status,
                Some(
                    StatusCode::NOT_FOUND
                        | StatusCode::METHOD_NOT_ALLOWED
                        | StatusCode::NOT_IMPLEMENTED
                )
            )
        {
            ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                "Claude account models endpoint is unavailable",
            )
        } else if !error.incomplete
            && error
                .status
                .is_none_or(|v| v.is_server_error() || v == StatusCode::REQUEST_TIMEOUT)
        {
            let mut failure = upstream_error(error.status);
            failure.code = Some("claude_catalog_transient");
            failure
        } else if matches!(
            error.status,
            Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS)
        ) || !error.incomplete
        {
            upstream_error(error.status)
        } else {
            menu_incomplete()
        }
    })?;
    Ok(ModelMenuCatalog::observed(
        rows.into_iter()
            .filter(|row| {
                crate::domain::providers::model_catalog::enabled(&row.raw)
                    && crate::domain::providers::model_catalog::text_output(&row.raw) != Some(false)
            })
            .map(as_menu_item)
            .collect(),
        "claude_oauth_models",
    ))
}

pub(super) async fn claude_saved_models(
    state: &ServerState,
    execution: &proxy::provider_ops::ProviderExecution,
    timeout: Duration,
    force: bool,
) -> Result<ProviderModelsFetchResult, ApiError> {
    let Some((ProviderType::ClaudeOAuth, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ApiError::conflict(
            "Claude model discovery needs a bound account",
        ));
    };
    let identity = AccountIdentity::load(state, ProviderType::ClaudeOAuth, id, generation).await?;
    let result = tokio::time::timeout(
        timeout.min(MENU_TIMEOUT),
        read_model_menu(state, &identity, force),
    )
    .await
    .map_err(|_| menu_unavailable("Claude account catalog timed out"))?;
    let account = identity.current(state).await?;
    if !state
        .provider_runtime_plan(execution.stored.app, &execution.stored.provider.id)
        .await
        .is_some_and(|p| {
            p.provider_revision == execution.plan.provider_revision
                && p.runtime_fingerprint == execution.plan.runtime_fingerprint
        })
    {
        return Err(ApiError::conflict(
            "Claude provider changed during discovery",
        ));
    }
    match result {
        Ok(snapshot) => {
            ensure_menu_snapshot_current(&account, identity.incarnation, &snapshot)?;
            let c = &snapshot.catalog;
            Ok(ProviderModelsFetchResult {
                url: CLAUDE_MODELS_URL.into(),
                source: Some(c.source.into()),
                stale: Some(c.stale),
                fetched_at_ms: c.fetched_at_ms,
                models: c
                    .items
                    .iter()
                    .map(|row| FetchedProviderModel {
                        id: row.id.clone(),
                        upstream_model: row.upstream_model.clone(),
                        display_name: row.display_name.clone(),
                        raw: json!({"id":row.id}),
                    })
                    .collect(),
            })
        }
        Err(error)
            if error.status == StatusCode::NOT_IMPLEMENTED
                || error.code == Some("claude_catalog_transient") =>
        {
            let mut fallback = claude_provider_models_fetch_result(
                crate::clients::oauth::claude_models::static_claude_model_catalog(),
            );
            fallback.stale = Some(true);
            Ok(fallback)
        }
        Err(error) => Err(error),
    }
}

async fn read_codex_catalog(
    http: &reqwest::Client,
    account: &Account,
    version: &str,
    previous: Option<&CachedModelMenu>,
    endpoint: &str,
) -> Result<ModelMenuCatalog, ApiError> {
    let (body, etag) = proxy::fetch_codex_model_menu_manifest(
        http,
        account,
        version,
        previous.and_then(|old| old.catalog.etag.as_ref()),
        endpoint,
    )
    .await
    .map_err(ApiError::proxy)?;
    if let Some(body) = body {
        let (models, source_empty) = parse_codex_menu(&body)?;
        let mut catalog = ModelMenuCatalog::observed(models, "codex_account_manifest");
        catalog.source_empty = source_empty;
        catalog.etag = etag;
        Ok(catalog)
    } else {
        let mut catalog = previous
            .filter(|old| old.catalog.etag.is_some())
            .ok_or_else(menu_incomplete)?
            .catalog
            .clone();
        catalog.etag = etag.or(catalog.etag);
        Ok(catalog)
    }
}

fn parse_codex_menu(body: &[u8]) -> Result<(Vec<ModelMenuItem>, bool), ApiError> {
    let manifest = proxy::codex_models::parse_manifest(body).map_err(|error| {
        if error.status == StatusCode::BAD_GATEWAY {
            menu_incomplete()
        } else {
            ApiError::proxy(error)
        }
    })?;
    let source_empty = manifest.models.is_empty();
    let modern = proxy::codex_models::modern_modes(&crate::codex_identity::configured_version());
    let models = manifest
        .models
        .into_iter()
        .filter(|row| row.listed)
        .map(|mut row| {
            let mut item = ModelMenuItem::new(row.id, row.display_name);
            if !modern {
                if let Some(efforts) = row.capabilities.reasoning_efforts.as_mut() {
                    efforts.retain(|effort| effort != "persistent");
                }
            }
            item.codex = Some(Box::new(row.capabilities));
            item
        })
        .collect();
    Ok((models, source_empty))
}

async fn remember_menu(state: &ServerState, identity: &AccountIdentity, menu: &ModelMenuCatalog) {
    let catalog = SupplierCatalog::collect(
        menu.fetched_at_ms,
        menu.stale,
        menu.items.iter().map(|item| {
            let name = item.display_name.as_deref().or_else(|| {
                (identity.provider_type == ProviderType::QoderCosy).then_some(item.id.as_str())
            });
            (
                item.upstream_model.as_str(),
                name,
                item.kiro.as_ref().and_then(|k| k.rate_multiplier.as_ref()),
            )
        }),
    );
    state
        .remember_account_catalog(
            identity.provider_type,
            &identity.id,
            identity.generation,
            catalog,
        )
        .await;
}

// Trae Intl exposes only the account directory. Never substitute CN rows or
// turn an advisory model into proof of a callable Share.
pub(in crate::api) async fn refresh_intl_directory(
    state: &ServerState,
    execution: &proxy::provider_ops::ProviderExecution,
) -> Result<(), ApiError> {
    let Some((ProviderType::TraeIntl, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ApiError::conflict(
            "Trae model catalog account binding changed",
        ));
    };
    let identity = AccountIdentity::load(state, ProviderType::TraeIntl, id, generation).await?;
    let snapshot = read_model_menu(state, &identity, false).await?;
    ensure_menu_snapshot_current(
        &identity.current(state).await?,
        identity.incarnation,
        &snapshot,
    )?;
    remember_menu(state, &identity, &snapshot.catalog).await;
    Ok(())
}

pub(super) async fn verified_trae_share_models(
    state: &ServerState,
    execution: &proxy::provider_ops::ProviderExecution,
) -> Result<ProviderModelsFetchResult, ApiError> {
    let Some((ProviderType::TraeIntl, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ApiError::conflict(
            "Trae model catalog account binding changed",
        ));
    };
    let identity = AccountIdentity::load(state, ProviderType::TraeIntl, id, generation).await?;
    let snapshot = tokio::time::timeout(MENU_TIMEOUT, read_model_menu(state, &identity, false))
        .await
        .map_err(|_| {
            ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Trae model catalog timed out")
        })??;
    let items = &snapshot.catalog.items;
    let verified = state
        .provider_model_menus
        .verified_trae_models(&snapshot.key, execution.stored.app, items)
        .await;
    ensure_menu_snapshot_current(
        &identity.current(state).await?,
        identity.incarnation,
        &snapshot,
    )?;
    remember_menu(state, &identity, &snapshot.catalog).await;
    Ok(ProviderModelsFetchResult {
        url: String::new(),
        models: items
            .iter()
            .filter(|item| verified.contains(item.upstream_model.as_str()))
            .map(|item| FetchedProviderModel {
                id: item.upstream_model.clone(),
                upstream_model: item.upstream_model.clone(),
                display_name: item.display_name.clone(),
                raw: Value::Null,
            })
            .collect(),
        source: Some("trae_intl_verified_raw_models".into()),
        stale: Some(snapshot.catalog.stale),
        fetched_at_ms: snapshot.catalog.fetched_at_ms,
    })
}

pub(super) async fn codex_saved_models(
    state: &ServerState,
    execution: &proxy::provider_ops::ProviderExecution,
    timeout: Duration,
) -> Result<ProviderModelsFetchResult, ApiError> {
    let Some((ProviderType::CodexOAuth, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ApiError::bad_request(
            "Codex model discovery requires a bound OAuth account",
        ));
    };
    let binding_current = || async {
        state
            .provider_runtime_plan(execution.stored.app, &execution.stored.provider.id)
            .await
            .is_some_and(|current| {
                current.provider_revision == execution.plan.provider_revision
                    && current.runtime_fingerprint == execution.plan.runtime_fingerprint
            })
    };
    if !binding_current().await {
        return Err(ApiError::conflict("Codex model discovery binding changed"));
    }
    let identity = AccountIdentity::load(state, ProviderType::CodexOAuth, id, generation).await?;
    let catalog = tokio::time::timeout(
        timeout.min(MENU_TIMEOUT),
        read_model_menu(state, &identity, false),
    )
    .await
    .map_err(|_| ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Codex model catalog timed out"))??;
    if !binding_current().await {
        return Err(ApiError::conflict("Codex model discovery binding changed"));
    }
    if execution
        .codex_catalog_identity()
        .is_some_and(|id| id.client_version != scope_version(ProviderType::CodexOAuth))
    {
        return Err(ApiError::conflict(
            "Codex client version changed during model discovery",
        ));
    }
    let account = identity.current(state).await?;
    ensure_menu_snapshot_current(&account, identity.incarnation, &catalog)?;
    Ok(ProviderModelsFetchResult {
        url: CODEX_MANIFEST_URL.to_string(),
        models: catalog
            .catalog
            .items
            .iter()
            .map(|row| FetchedProviderModel {
                id: row.id.clone(),
                upstream_model: row.upstream_model.clone(),
                display_name: row.display_name.clone(),
                raw: json!({"id": row.id, "source": "codex_account_manifest", "capabilities": row.codex}),
            })
            .collect(),
        source: Some(catalog.catalog.source.into()),
        stale: Some(catalog.catalog.stale),
        fetched_at_ms: catalog.catalog.fetched_at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};

    fn account(provider_type: ProviderType) -> Account {
        serde_json::from_value(json!({
            "id": "catalog-test", "providerType": provider_type,
            "accessToken": "fixture-bearer",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn buddy_menu_separates_visible_diagnostics_from_routable_models() {
        use crate::domain::codebuddy::CodeBuddySite;
        use crate::proxy::codebuddy_runtime::{
            parse_buddy_model_catalog, CodeBuddyRuntimeCache, CodeBuddyRuntimeScope,
        };
        for provider in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
            let scope = CodeBuddyRuntimeScope::account_preview(
                provider,
                "fixture",
                CodeBuddySite::Cn,
                "www.codebuddy.cn",
                1,
                1,
                1,
                "fixture",
            )
            .unwrap();
            let body = json!({"models":[
                {"id":"hy3","supportsReasoning":false},
                {"id":"glm-5.2"},
                {"id":"default","supportsReasoning":true,"reasoning":{"supportedEfforts":["low","high"]}}
            ]});
            let parsed = parse_buddy_model_catalog(&body, provider, CodeBuddySite::Cn).unwrap();
            let catalog = CodeBuddyRuntimeCache::default()
                .insert_catalog(scope, parsed, 1)
                .await;
            let menu = buddy_model_menu(provider, &catalog);
            assert_eq!(menu.items.len(), 3);
            for row in menu.items {
                assert_eq!(row.note, (row.id != "hy3").then_some("not_selectable"));
            }
        }
    }

    #[test]
    fn native_probe_requires_text_with_one_successful_terminal() {
        let good = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
        assert!(strict_text_probe_completed(AppKind::Codex, good, true));
        assert!(!strict_text_probe_completed(
            AppKind::Codex,
            b"data: [DONE]\n\n",
            true
        ));
        assert!(!strict_text_probe_completed(
            AppKind::Codex,
            &good[..60],
            true
        ));
        let repeated = [good.as_slice(), good.as_slice()].concat();
        assert!(!strict_text_probe_completed(
            AppKind::Codex,
            &repeated,
            true
        ));
        let truncated = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"OK\"}\n\ndata: {\"type\":\"response.incomplete\",\"response\":{\"status\":\"incomplete\"}}\n\n";
        assert!(!strict_text_probe_completed(
            AppKind::Codex,
            truncated,
            true
        ));
    }

    async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
        )
    }

    #[test]
    fn registry_projects_fixed_and_test_independently_for_every_oauth_family() {
        let families = [
            "claude_oauth",
            "openai_oauth",
            "grok_oauth",
            "kiro_oauth",
            "amazon_q_oauth",
            "github_copilot",
            "kimi_code",
            "qoder_cosy",
            "devin_oauth",
            "codebuddy_oauth",
            "workbuddy_oauth",
            "trae_solo",
            "trae_raw_chat",
            "trae_raw_chat_intl",
        ];
        for family in families {
            let (_, surfaces) = active_menu_surfaces(&format!("family.{family}")).unwrap();
            assert_eq!(surfaces.len(), if family == "claude_oauth" { 1 } else { 2 });
            for s in surfaces.values() {
                assert!(s.test, "{family}");
                assert_eq!(s.fixed, !family.starts_with("trae_raw_chat"), "{family}");
            }
        }
        for family in [
            "google_oauth",
            "antigravity_oauth",
            "ollama_cloud",
            "deepseek_account",
            "custom_http",
        ] {
            assert!(active_menu_surfaces(&format!("family.{family}")).is_err());
        }
    }

    #[tokio::test]
    async fn claude_accumulates_only_a_complete_account_catalog() {
        let (url, task) = serve(Router::new().route("/models", get(
            |headers: HeaderMap, Query(query): Query<BTreeMap<String, String>>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-bearer");
                assert_eq!(headers["anthropic-beta"], "oauth-2025-04-20");
                assert_eq!(query["limit"], "100");
                match query.get("after_id").map(String::as_str) {
                    None => Json(json!({"data":[{"id":"claude-first"}], "has_more": true, "last_id":"cursor/=1"})),
                    Some("cursor/=1") => Json(json!({"data":[{"id":"claude-second","display_name":"Second"}], "has_more":false})),
                    _ => panic!("wrong pagination cursor"),
                }
            }
        ))).await;
        let catalog = read_claude_catalog(
            &reqwest::Client::new(),
            &account(ProviderType::ClaudeOAuth),
            &url,
        )
        .await
        .unwrap();
        assert_eq!(
            catalog
                .items
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["claude-first", "claude-second"]
        );
        task.abort();

        let (url, task) = serve(Router::new().route(
            "/models",
            get(|| async { Json(json!({"data":[{"id":"first"}], "has_more": true})) }),
        ))
        .await;
        let error = read_claude_catalog(
            &reqwest::Client::new(),
            &account(ProviderType::ClaudeOAuth),
            &url,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, Some(MODEL_MENU_INCOMPLETE));
        task.abort();
    }

    #[tokio::test]
    async fn codex_revalidates_a_conditional_menu_for_the_same_workspace() {
        let (url, task) = serve(Router::new().route(
            "/models",
            get(
                |headers: HeaderMap, Query(query): Query<BTreeMap<String, String>>| async move {
                    assert_eq!(headers["authorization"], "Bearer fixture-bearer");
                    assert_eq!(headers["chatgpt-account-id"], "workspace-test");
                    assert_eq!(query["client_version"], "0.155.0");
                    if headers.contains_key("if-none-match") {
                        assert_eq!(headers["if-none-match"], "\"manifest-v1\"");
                        StatusCode::NOT_MODIFIED.into_response()
                    } else {
                        (
                            [("etag", "\"manifest-v1\"")],
                            Json(json!({"models":[
                                {"slug":"gpt-first","display_name":"First","visibility":"list"},
                                {"slug":"hidden","visibility":"hide"},
                                {"slug":"gpt-second","input_modalities":["image","text"]},
                            ]})),
                        )
                            .into_response()
                    }
                },
            ),
        ))
        .await;
        let mut account = account(ProviderType::CodexOAuth);
        account.profile =
            Some(json!({"codexWorkspaceProvenance":{"workspaceId":"workspace-test"}}));
        assert_eq!(
            crate::domain::accounts::store::effective_codex_workspace_id(&account).as_deref(),
            Some("workspace-test")
        );
        let version = "0.155.0";
        let client = reqwest::Client::new();
        let fresh = read_codex_catalog(&client, &account, version, None, &url)
            .await
            .unwrap();
        assert_eq!(
            fresh
                .items
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["gpt-first", "gpt-second"]
        );
        let cache = crate::state::provider_model_menu::ModelMenuCache::default();
        let key = model_menu_cache_key(&account, 1, version);
        let previous = cache.insert(key, fresh).await.unwrap();
        let revalidated = read_codex_catalog(&client, &account, version, Some(&previous), &url)
            .await
            .unwrap();
        assert_eq!(revalidated.items.len(), 2);
        assert_eq!(revalidated.etag, previous.catalog.etag);
        assert_eq!(revalidated.fetched_at_ms, previous.catalog.fetched_at_ms);
        account.profile =
            Some(json!({"codexWorkspaceProvenance":{"workspaceId":"another-workspace"}}));
        assert_ne!(key, model_menu_cache_key(&account, 1, version));
        assert_ne!(key, model_menu_cache_key(&account, 2, version));
        let (models, source_empty) = parse_codex_menu(br#"{"models":[]}"#).unwrap();
        assert!(source_empty && models.is_empty());
        let (models, source_empty) =
            parse_codex_menu(br#"{"models":[{"slug":"hidden","visibility":"hide"}]}"#).unwrap();
        assert!(!source_empty && models.is_empty());
        assert!(parse_codex_menu(br#"{"models":[{"slug":"one"},{"slug":"ONE"}]}"#).is_err());
        assert!(parse_codex_menu(br#"{"models":[{}]}"#).is_err());
        task.abort();
    }
}
