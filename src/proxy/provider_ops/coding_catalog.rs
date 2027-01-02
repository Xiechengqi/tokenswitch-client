//! Only a verified, plan-specific models route may supersede the Registry.
//! A compatible chat route is not proof of such a directory.
use super::ProviderExecution;
use crate::proxy::ProxyError;
use crate::state::{
    provider_model_menu::{
        CachedModelMenu, ModelMenuCatalog, ModelMenuItem, MODEL_MENU_REFRESH_COALESCE,
        MODEL_MENU_TTL,
    },
    ServerState,
};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};

impl ProviderExecution {
    pub(crate) fn has_coding_catalog(&self) -> bool {
        matches!(
            self.plan.profile_id.as_str(),
            "codex.kimi_coding_api_key" | "claude.kimi_coding_api_key"
        ) && self
            .plan
            .coding_plan
            .as_ref()
            .is_some_and(|c| c.fixed_origin == "https://api.kimi.com")
    }

    pub(crate) async fn coding_catalog(
        &self,
        state: &ServerState,
        refresh: bool,
        timeout: Duration,
    ) -> Result<Option<Arc<CachedModelMenu>>, ProxyError> {
        if !self.has_coding_catalog() {
            return Ok(None);
        }
        let read = async {
            let cache = &state.provider_model_menus;
            #[cfg(not(test))]
            let mut target = crate::domain::kimi_cli::KIMI_MODELS_URL.to_owned();
            #[cfg(test)]
            let mut target = {
                // Tests must provide their own loopback server.
                let Some(url) =
                    self.stored.provider.settings_config["testCodingCatalogUrl"].as_str()
                else {
                    return Ok(None);
                };
                assert!(url.starts_with("http://127.0.0.1:"));
                url.to_owned()
            };
            let mut headers = vec![];
            let auth = self.materialize_auth(&state.accounts_snapshot().await)?;
            self.apply_auth_for_method("GET", &mut headers, &mut target, &auth)?;
            self.finalize_outbound_identity(&mut headers)?;
            let mut digest = Sha256::new();
            digest.update(b"coding-plan-directory:v1");
            serde_json::to_writer(
                &mut digest,
                &(
                    &self.plan.provider_key,
                    &self.plan.profile_id,
                    self.plan.provider_revision,
                    &self.plan.auth_ref,
                    &self.plan.runtime_fingerprint,
                    &headers,
                ),
            )
            .expect("serializable provider scope");
            let key: [u8; 32] = digest.finalize().into();
            let _guard = cache
                .lock(&key)
                .await
                .ok_or_else(ProxyError::request_memory_exhausted)?;
            let prior = cache.get(&key).await;
            if let Some(hit) = prior.as_ref().filter(|hit| {
                hit.checked_at.elapsed()
                    < if refresh {
                        MODEL_MENU_REFRESH_COALESCE
                    } else {
                        MODEL_MENU_TTL
                    }
            }) {
                return Ok((hit.catalog.source != "registry_coding_plan").then(|| hit.clone()));
            }
            // Invalidate before I/O, including cancellation and authentication failure.
            cache.remove(&key).await;
            let mut outbound = reqwest::header::HeaderMap::new();
            crate::proxy::outbound_request::insert_target_headers(&mut outbound, &headers)?;
            let mut response = state
                .web_session_http_client()
                .await
                .get(target)
                .headers(outbound)
                .send()
                .await
                .map_err(|_| ProxyError::bad_gateway("Coding plan directory unavailable"))?;
            let status = response.status();
            let catalog = if matches!(
                status,
                StatusCode::NOT_FOUND
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::NOT_IMPLEMENTED
            ) {
                ModelMenuCatalog::observed(vec![], "registry_coding_plan")
            } else {
                if !status.is_success() {
                    return Err(ProxyError {
                        status: if status.is_client_error() {
                            status
                        } else {
                            StatusCode::BAD_GATEWAY
                        },
                        message: format!("Coding plan directory returned HTTP {status}"),
                    });
                }
                const LIMIT: usize = 1024 * 1024;
                let memory = crate::infra::resident_flights::CatalogFetchMemory::new(
                    crate::infra::resident_memory::process_resident_memory(),
                    LIMIT,
                )
                .ok_or_else(ProxyError::request_memory_exhausted)?;
                let body = crate::infra::http::read_response_body_limited(&mut response, LIMIT)
                    .await
                    .map_err(|_| ProxyError::bad_gateway("Incomplete coding plan directory"))?;
                let _parsing = memory
                    .parsing(&body)
                    .ok_or_else(ProxyError::request_memory_exhausted)?;
                let raw = serde_json::from_slice(&body)
                    .map_err(|_| ProxyError::bad_gateway("Invalid coding plan directory"))?;
                let parsed = crate::proxy::kimi_runtime::parse_kimi_models(&raw)
                    .map_err(ProxyError::bad_gateway)?;
                let items = parsed
                    .models
                    .into_iter()
                    .map(|m| {
                        use crate::proxy::codex_models::{descriptor_tools, shell_disabled};
                        ModelMenuItem {
                            codex_shell_disabled: shell_disabled(&m.raw)
                                || descriptor_tools(&m.raw) == Some(false)
                                || m.raw["supports_tool_use"] == false,
                            ..ModelMenuItem::new(
                                m.id,
                                m.raw["display_name"].as_str().map(str::to_owned),
                            )
                        }
                    })
                    .collect();
                ModelMenuCatalog::observed(items, "upstream_coding_plan")
            };
            if !self.is_current(state).await {
                return Err(ProxyError {
                    status: StatusCode::CONFLICT,
                    message: "Coding plan binding changed during model discovery".into(),
                });
            }
            let menu = cache
                .insert(key, catalog)
                .await
                .ok_or_else(ProxyError::request_memory_exhausted)?;
            Ok((menu.catalog.source != "registry_coding_plan").then_some(menu))
        };
        tokio::time::timeout(timeout.min(Duration::from_secs(15)), read)
            .await
            .map_err(|_| ProxyError::bad_gateway("Coding plan directory timed out"))?
    }
}
