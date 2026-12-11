use super::*;
use crate::domain::providers::store::ProviderStoreFormat;
use zeroize::Zeroizing;

pub(super) fn require_device_storage(store: &ProviderStore) -> Result<(), ProviderCommandError> {
    if store.format == ProviderStoreFormat::S2 {
        Ok(())
    } else {
        Err(ProviderCommandError::Invalid(
            "Ollama Subscription requires encrypted S2 Provider storage. Stop the Server, run config migrate-provider-store to preview the migration, then run config migrate-provider-store --apply.".into(),
        ))
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OllamaDeviceAction {
    Status,
    Start,
    Confirm,
    Revoke,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OllamaDeviceStatus {
    status: &'static str,
    credential_generation: u64,
    provider_revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    connect_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_id: Option<String>,
}

fn device_status(target: &OllamaCloudTarget, device: Option<&DeviceKey>) -> OllamaDeviceStatus {
    let account = device.and_then(DeviceKey::account);
    OllamaDeviceStatus {
        status: if account.is_some() {
            "connected"
        } else if device.is_some() {
            "pending"
        } else {
            "unconfigured"
        },
        credential_generation: target.cache_key.credential_generation,
        provider_revision: target.provider_revision,
        connect_url: device
            .filter(|_| account.is_none())
            .map(DeviceKey::connect_url),
        account_id: account.map(|id| id.to_string()),
    }
}

fn changed() -> ProviderCommandError {
    ProviderCommandError::Conflict {
        code: "ollama_device_changed",
        message: "Ollama device binding changed. Reload the Provider.".into(),
    }
}

impl ServerStateInner {
    pub async fn ollama_device_command(
        self: &Arc<Self>,
        provider_key: ProviderKey,
        action: OllamaDeviceAction,
        generation: Option<u64>,
        revision: Option<u64>,
    ) -> anyhow::Result<Result<OllamaDeviceStatus, ProviderCommandError>> {
        if action == OllamaDeviceAction::Revoke {
            // Finish local cleanup even if the browser closes after the DELETE was sent.
            let state = Arc::clone(self);
            return tokio::spawn(async move {
                state
                    .update_ollama_device(provider_key, action, generation, revision)
                    .await
            })
            .await
            .context("Ollama device revocation coordinator stopped")?;
        }
        self.update_ollama_device(provider_key, action, generation, revision)
            .await
    }

    async fn update_ollama_device(
        self: &Arc<Self>,
        provider_key: ProviderKey,
        action: OllamaDeviceAction,
        generation: Option<u64>,
        revision: Option<u64>,
    ) -> anyhow::Result<Result<OllamaDeviceStatus, ProviderCommandError>> {
        let (target, old, pinned) = {
            let providers = self.providers.read().await;
            let target = match ollama_cloud_target_from_store(&providers, &provider_key) {
                Ok(t) => t,
                Err(e) => return Ok(Err(e)),
            };
            let source = &target.cache_key.credential_source_key;
            let stored = providers
                .providers
                .iter()
                .find(|s| s.app == source.app && s.provider.id == source.provider_id)
                .context("missing device source")?;
            if !stored
                .resource
                .profile_id
                .as_ref()
                .is_some_and(|p| device_profile(p.as_str()))
            {
                return Ok(Err(ProviderCommandError::Invalid(
                    "Select an Ollama Subscription Provider".into(),
                )));
            }
            if action != OllamaDeviceAction::Status {
                if generation != Some(target.cache_key.credential_generation)
                    || revision != Some(target.provider_revision)
                {
                    return Ok(Err(changed()));
                }
                if let Err(error) = require_device_storage(&providers) {
                    return Ok(Err(error));
                }
            }
            let mut materialized = providers.materialize_provider_record(stored)?;
            let old = materialized
                .provider
                .settings_config
                .get("ollamaDeviceKey")
                .and_then(Value::as_str)
                .map(|v| Zeroizing::new(v.to_owned()));
            let pinned = materialized
                .provider
                .settings_config
                .get("ollamaDeviceAccountId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            crate::domain::providers::credentials::zeroize_materialized_provider(
                &mut materialized.provider,
            );
            (target, old, pinned)
        };
        let mut key = old.as_ref().map(|v| DeviceKey::decode(v)).transpose()?;
        let client = self.ollama_cloud_client.read().await.clone();
        match (action, key.as_mut()) {
            (OllamaDeviceAction::Status, _)
            | (OllamaDeviceAction::Start, Some(_))
            | (OllamaDeviceAction::Revoke, None) => {
                return Ok(Ok(device_status(&target, key.as_ref())))
            }
            (OllamaDeviceAction::Start, None) => key = Some(DeviceKey::generate()),
            (OllamaDeviceAction::Confirm, None) => {
                return Ok(Err(ProviderCommandError::Invalid(
                    "Start Ollama device sign-in first".into(),
                )))
            }
            (OllamaDeviceAction::Confirm, Some(device)) => {
                let profile = match client.device_account(device).await {
                    Ok(profile) => profile,
                    Err(error) if error.device_signin_required => {
                        if device.account().is_none() {
                            return Ok(Ok(device_status(&target, Some(device))));
                        }
                        device.clear_binding();
                        return self.commit_ollama_binding(target, old, key, false).await;
                    }
                    Err(e) => {
                        return Ok(Err(ProviderCommandError::Invalid(
                            e.public_message().into(),
                        )))
                    }
                };
                let id = profile.id.as_deref().unwrap_or_default();
                let remote_id = uuid::Uuid::parse_str(id).ok().filter(|id| !id.is_nil());
                if let (Some(pin), Some(remote_id)) = (pinned.as_ref(), remote_id) {
                    if uuid::Uuid::parse_str(pin).ok() != Some(remote_id) {
                        if device.account().is_some() {
                            device.clear_binding();
                            if let Err(error) =
                                self.commit_ollama_binding(target, old, key, false).await?
                            {
                                return Ok(Err(error));
                            }
                        }
                        return Ok(Err(ProviderCommandError::Invalid(
                            "This Provider is bound to a different Ollama account".into(),
                        )));
                    }
                }
                if let Err(e) = device.bind(id) {
                    return Ok(Err(ProviderCommandError::Invalid(e.to_string())));
                }
            }
            (OllamaDeviceAction::Revoke, Some(device)) => {
                if let Err(error) = client.disconnect(device).await {
                    return Ok(Err(ProviderCommandError::Invalid(
                        error.public_message().into(),
                    )));
                }
                key = None;
            }
        }
        self.commit_ollama_binding(target, old, key, action == OllamaDeviceAction::Revoke)
            .await
    }

    pub(super) async fn suspend_ollama_binding(
        self: &Arc<Self>,
        target: OllamaCloudTarget,
        mut key: DeviceKey,
    ) -> anyhow::Result<Result<OllamaDeviceStatus, ProviderCommandError>> {
        let old = key.encode();
        key.clear_binding();
        self.commit_ollama_binding(target, Some(old), Some(key), false)
            .await
    }

    async fn commit_ollama_binding(
        self: &Arc<Self>,
        target: OllamaCloudTarget,
        old: Option<Zeroizing<String>>,
        key: Option<DeviceKey>,
        revoked: bool,
    ) -> anyhow::Result<Result<OllamaDeviceStatus, ProviderCommandError>> {
        let source = target.cache_key.credential_source_key.clone();
        self.commit_provider_change(move |store| {
            let current = ollama_cloud_target_from_store(store, &target.provider_key)?;
            // DELETE targets a particular public key. Unrelated edits and confirmation of that same
            // key can finish while the network is slow. A replacement key must remain untouched.
            if current.cache_key.credential_source_key != source || (!revoked && current != target)
            {
                return Err(changed());
            }
            let next = key.as_ref().map(DeviceKey::encode);
            let account = key.as_ref().and_then(DeviceKey::account);
            let mut modified = false;
            for stored in &mut store.providers {
                if !stored
                    .resource
                    .profile_id
                    .as_ref()
                    .is_some_and(|p| device_profile(p.as_str()))
                {
                    continue;
                }
                let provider_source = shared_credential_source_key(stored)
                    .map_err(|e| ProviderCommandError::Invalid(e.to_string()))?
                    .unwrap_or_else(|| ProviderKey {
                        app: stored.app,
                        provider_id: stored.provider.id.clone(),
                    });
                if provider_source != source {
                    continue;
                }
                let settings =
                    stored
                        .provider
                        .settings_config
                        .as_object_mut()
                        .ok_or_else(|| {
                            ProviderCommandError::Invalid("invalid device Provider settings".into())
                        })?;
                let stored_key = settings.get("ollamaDeviceKey").and_then(Value::as_str);
                let expected = old.as_deref().map(String::as_str);
                if revoked && stored_key.is_none() {
                    continue;
                }
                if stored_key != expected {
                    let same_device = revoked
                        && stored_key
                            .and_then(|v| v.split_once(':').map(|(_, seed)| seed))
                            .zip(expected.and_then(|v| v.split_once(':').map(|(_, seed)| seed)))
                            .is_some_and(|(a, b)| a == b);
                    if !same_device {
                        return Err(changed());
                    }
                }
                if old.as_ref().map(|v| v.as_str()) == next.as_ref().map(|v| v.as_str()) {
                    continue;
                }
                if account.is_some() {
                    settings.insert("ollamaDeviceConfirmed".into(), Value::Bool(true));
                } else {
                    settings.remove("ollamaDeviceConfirmed");
                }
                if let Some(next) = next.as_ref() {
                    settings.insert(
                        "ollamaDeviceKey".into(),
                        Value::String(next.as_str().to_owned()),
                    );
                    if let Some(id) = account {
                        settings.insert(
                            "ollamaDeviceAccountId".into(),
                            Value::String(id.to_string()),
                        );
                    }
                } else {
                    settings.remove("ollamaDeviceKey");
                }
                stored.resource.credential_generation =
                    stored.resource.credential_generation.saturating_add(1);
                stored.resource.revision = stored.resource.revision.saturating_add(1);
                modified = true;
            }
            let after = ollama_cloud_target_from_store(store, &target.provider_key)?;
            Ok((device_status(&after, key.as_ref()), modified))
        })
        .await
    }
}
