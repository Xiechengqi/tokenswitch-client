use super::*;
use crate::domain::trae::evidence::{agent_rows, Directory, Function};

pub(crate) fn parse_sources(
    sources: Directory,
    raw: bool,
) -> Result<FetchedTraeModelCatalog, String> {
    if raw {
        return parse_trae_raw_catalog(&sources.base);
    }
    let mut catalog = parse_trae_model_catalog(&sources.base)?;
    let remote = sources
        .groups
        .as_ref()
        .map(agent_rows)
        .transpose()?
        .unwrap_or_default();
    for proof in sources.receipts {
        let id = &proof.model;
        let row = match proof.function {
            Function::SoloWorkLite => catalog.raw_configs.get(id),
            Function::SoloAgentRemote => remote.iter().find(|row| row["name"] == *id),
        };
        let Some(row) = row else { continue };
        let Some(mut admission) = proof.for_row(row) else {
            continue;
        };
        if declared_image_support(row) == Some(false) {
            admission.images = false;
        }
        if proof.function == Function::SoloAgentRemote {
            // An overlapping work model keeps its original rail. Never route
            // by alias, change a model's group on a rejection or import hidden rows.
            if catalog
                .enabled_models
                .iter()
                .any(|m| canonical_model_id(m) == canonical_model_id(id))
                || ["status", "selectable"].iter().any(|key| {
                    row.get(key)
                        .is_some_and(|flag| flag.as_bool() != Some(true))
                })
                || row
                    .get("is_invisible_to_user")
                    .is_some_and(|v| v.as_bool() != Some(false))
                || HIDDEN_CONFIG_NAMES
                    .iter()
                    .any(|name| id.eq_ignore_ascii_case(name))
                || id.starts_with("custom_model_")
            {
                continue;
            }
            if catalog.enabled_models.len() >= MAX_MODEL_CATALOG_ENTRIES {
                return Err("too many Trae SOLO models".into());
            }
            let name = row["display_name"]
                .as_str()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(id);
            let cap = parse_model_capability(
                id,
                name,
                row.as_object().ok_or("invalid SOLO model")?,
                None,
            )?;
            catalog.enabled_models.push(id.clone());
            catalog.capabilities.insert(id.clone(), cap);
            catalog.raw_configs.insert(id.clone(), row.clone());
        }
        let capability = catalog
            .capabilities
            .get_mut(id)
            .ok_or("missing SOLO capability")?;
        capability.solo = admission;
        capability.supports_images = Some(admission.images);
    }
    catalog
        .enabled_models
        .sort_by_key(|id| id.to_ascii_lowercase());
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::trae::evidence::{admitted, row_digest, Receipt, AGENT};
    use serde_json::json;
    fn catalog(row: &Value, receipts: Vec<Receipt>) -> FetchedTraeModelCatalog {
        parse_sources(Directory{base:json!({"config_info_list":[{"config_name":"Work","display_config":{"display_name":"Work"}}]}),
            groups:Some(json!({"data":{"list":[{"function":AGENT,"models":[row]}]}})),receipts},false).unwrap()
    }
    #[tokio::test]
    async fn trae_solo_receipt_binds_account_row_and_epoch_without_stale_or_alias_admission() {
        let row = json!({"name":"Agent","display_name":"Agent","status":true,"selectable":true});
        let receipt = Receipt {
            binding: "a".repeat(64),
            model: "Agent".into(),
            function: Function::SoloAgentRemote,
            row_sha256: row_digest(&row),
            observed_at_ms: 1,
            lines: true,
            images: true,
            omit_config_name_pair_sha256: None,
            stable_session_pair_sha256: None,
            stream_sha256: "b".repeat(64),
        };
        let mut restricted = row.clone();
        restricted["multimodal"] = json!(true);
        restricted["supportsImages"] = json!(false);
        let mut proof = receipt.clone();
        proof.row_sha256 = row_digest(&restricted);
        assert_eq!(
            catalog(&restricted, vec![proof]).capabilities["Agent"].supports_images,
            Some(false)
        );
        let input = serde_json::to_string(&[&receipt]).unwrap();
        assert!(admitted(&input, "other", 1).is_empty());
        assert!(admitted(&input, &receipt.binding, 0).is_empty());
        assert!(admitted(&input, &receipt.binding, 86_400_001).is_empty());
        assert!(admitted(
            &serde_json::to_string(&[&receipt, &receipt]).unwrap(),
            &receipt.binding,
            1
        )
        .is_empty());
        let accept = || admitted(&input, &receipt.binding, 1);
        let mut changed = row.clone();
        changed["selectable"] = json!(false);
        assert_eq!(catalog(&row, vec![]).enabled_models, ["Work"]);
        assert_eq!(catalog(&changed, accept()).enabled_models, ["Work"]);
        let cache = TraeRuntimeCache::with_parent(ResidentMemoryBudget::new(None));
        let scope = TraeRuntimeScope("test".into());
        let first = cache
            .insert_catalog(scope.clone(), catalog(&row, accept()), 86_400_000)
            .await
            .unwrap();
        assert!(first.admits_generation(86_400_000));
        assert!(!first.admits_generation(86_400_001));
        assert!(cache.stale_catalog(&scope, 86_400_001).await.is_none());
        assert_eq!(first.resolve_model("Agent").unwrap(), "Agent");
        assert!(first.resolve_model("agent").is_err());
        let cap = &first.capabilities["Agent"];
        assert!(cap.solo.lines && cap.solo.images && cap.supports_images == Some(true));
        let body = crate::proxy::trae::build_trae_payload(
            &json!({"function":"spoofed","messages":[{"role":"user","content":"hi"}]}),
            "Agent",
            cap,
        )
        .unwrap();
        assert_eq!(body["function"], AGENT);
        assert_eq!(body["config_name"], "Agent");
        assert!(body.get("session_id").is_none());
        let mut paired = receipt.clone();
        paired.omit_config_name_pair_sha256 = Some("d".repeat(64));
        paired.stable_session_pair_sha256 = Some("e".repeat(64));
        let verified = catalog(
            &row,
            admitted(
                &serde_json::to_string(&[paired]).unwrap(),
                &receipt.binding,
                1,
            ),
        );
        let cap = &verified.capabilities["Agent"];
        let body = crate::proxy::trae::build_trae_payload(&json!({"config_name":"spoof","session_id":"spoof","messages":[{"role":"user","content":"hi"}]}),"Agent",cap).unwrap();
        assert!(body.get("config_name").is_none() && body.get("session_id").is_none());
        let mut ctx = crate::domain::usage::store::UsageLogContext {
            share_id: Some("a".into()),
            user_email: Some("owner@test".into()),
            session_id: Some("one".into()),
            ..Default::default()
        };
        let first_session = scope.solo_session(&ctx, cap).unwrap();
        assert_eq!(scope.solo_session(&ctx, cap).unwrap(), first_session);
        assert_ne!(
            TraeRuntimeScope("other-generation".into())
                .solo_session(&ctx, cap)
                .unwrap(),
            first_session
        );
        ctx.user_email = Some("other@test".into());
        assert_ne!(scope.solo_session(&ctx, cap).unwrap(), first_session);
        ctx.user_email = Some("owner@test".into());
        ctx.share_id = Some("other".into());
        assert_ne!(scope.solo_session(&ctx, cap).unwrap(), first_session);
        ctx.session_id = None;
        assert!(scope.solo_session(&ctx, cap).is_none());
        cache
            .insert_catalog(scope.clone(), catalog(&changed, accept()), 86_400_000)
            .await
            .unwrap();
        cache
            .insert_catalog(scope, catalog(&row, accept()), 86_400_000)
            .await
            .unwrap();
        assert!(!first.admits_generation(86_400_000));
    }
}
