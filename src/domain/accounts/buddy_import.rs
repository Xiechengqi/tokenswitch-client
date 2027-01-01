//! Explicit product/site imports. External exports are input formats, never
//! runtime configuration; only reviewed credential/profile fields survive.
use serde_json::{json, Value};

use super::store::UpsertAccountInput;
use crate::domain::codebuddy::{buddy_account_id, buddy_product_policy, CodeBuddySite};
use crate::domain::providers::model::ProviderType;

fn import_entries(payload: &Value) -> Result<&[Value], String> {
    if let Some(entries) = payload.as_array() {
        return Ok(entries);
    }
    let is_accounts_format = |label: &str| label.trim().eq_ignore_ascii_case("workbuddy-accounts");
    let labels = ["format", "exportType"];
    if payload.get("accounts").is_none()
        && !labels.iter().any(|key| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(is_accounts_format)
        })
    {
        return Ok(std::slice::from_ref(payload));
    }
    for key in labels {
        if let Some(value) = payload.get(key) {
            let label = value
                .as_str()
                .ok_or_else(|| format!("invalid Buddy package {key}"))?;
            if !label.trim().is_empty() && !is_accounts_format(label) {
                return Err(format!("unsupported Buddy package {key}"));
            }
        }
    }
    let rows = payload
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or("Buddy package requires an accounts array")?;
    Ok(rows)
}

#[derive(Debug)]
pub struct BuddyImportError {
    pub reason: String,
    pub no_credentials: bool,
}

impl From<String> for BuddyImportError {
    fn from(reason: String) -> Self {
        Self {
            reason,
            no_credentials: false,
        }
    }
}

impl From<&str> for BuddyImportError {
    fn from(reason: &str) -> Self {
        reason.to_string().into()
    }
}

pub fn normalize_buddy_import(
    product: ProviderType,
    site: CodeBuddySite,
    payload: &Value,
) -> Result<Vec<UpsertAccountInput>, BuddyImportError> {
    let policy = buddy_product_policy(product, site)?;
    if serde_json::to_vec(payload)
        .map_err(|_| "invalid credentials JSON")?
        .len()
        > 1024 * 1024
    {
        return Err("credential import exceeds 1 MiB".into());
    }
    fn encrypted(value: &Value) -> bool {
        match value {
            Value::Object(object) => {
                object.contains_key("$wbEncrypted") || object.values().any(encrypted)
            }
            Value::Array(values) => values.iter().any(encrypted),
            _ => false,
        }
    }
    if encrypted(payload) {
        return Err(
            "desktop $wbEncrypted credentials cannot be decrypted by Server; use native login"
                .into(),
        );
    }
    let validate_scope = |value: &Value| -> Result<(), BuddyImportError> {
        for key in ["providerType", "provider_type"] {
            if value
                .get(key)
                .is_some_and(|value| value.as_str() != Some(product.as_str()))
            {
                return Err("imported product does not match the explicit providerType".into());
            }
        }
        if value.get("apiKey").and_then(Value::as_bool) == Some(true) {
            return Err(BuddyImportError {
                reason: "Buddy subscription import requires OAuth credentials".into(),
                no_credentials: true,
            });
        }
        for key in ["site", "realm", "variant"] {
            let Some(declared) = value.get(key) else {
                continue;
            };
            let label = declared.as_str().map(str::trim);
            // Legacy Switch files can omit the variant; its international
            // exporter also uses "ai" in place of the Server's "intl".
            let label = match (key, label) {
                ("variant", None) if declared.is_null() => continue,
                ("variant", Some("")) => continue,
                ("variant", Some(label)) if label.eq_ignore_ascii_case("ai") => Some("intl"),
                (_, label) => label,
            };
            if label.and_then(|label| CodeBuddySite::parse(label).ok()) != Some(site) {
                return Err(format!("imported {key} does not match the explicit site").into());
            }
        }
        if value
            .get("domain")
            .and_then(Value::as_str)
            .is_some_and(|domain| {
                !domain.trim().is_empty() && site.canonical_token_domain(domain).is_none()
            })
        {
            return Err("import domain is outside the explicit site".into());
        }
        for key in ["productPlatform", "product_platform", "platform"] {
            if value
                .get(key)
                .is_some_and(|value| value.as_str() != Some(policy.auth_platform))
            {
                return Err(
                    "imported platform does not match the explicit product and site".into(),
                );
            }
        }
        Ok(())
    };
    let entries = import_entries(payload)?;
    if payload.get("accounts").is_some() {
        validate_scope(payload)?;
    }
    if entries.is_empty() || entries.len() > 32 {
        return Err("import requires 1 to 32 accounts".into());
    }
    let mut identities = std::collections::BTreeSet::new();
    entries
        .iter()
        .map(|entry| {
            if !entry.is_object() {
                return Err("credential entry must be an object".into());
            }
            let auth = entry.get("auth").unwrap_or(entry);
            let profile = entry
                .get("account")
                .or_else(|| entry.get("profile"))
                .unwrap_or(entry);
            for value in [entry, auth, profile] {
                validate_scope(value)?;
            }
            let field = |value: &Value, keys: &[&str]| -> Option<String> {
                keys.iter()
                    .find_map(|key| value.get(*key).and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            let refresh = field(auth, &["refreshToken", "refresh_token"]);
            let access = field(auth, &["accessToken", "access_token"])
                .ok_or_else(|| BuddyImportError {
                    reason: "import is missing accessToken".into(),
                    no_credentials: refresh.is_none(),
                })?;
            let refresh = refresh.ok_or("import is missing refreshToken")?;
            let uid =
                field(profile, &["uid", "userId", "user_id"]).ok_or("import is missing uid")?;
            let domain = field(auth, &["domain"])
                .or_else(|| field(profile, &["domain"]))
                .ok_or("import is missing domain")?;
            let domain = site
                .canonical_token_domain(&domain)
                .ok_or("import domain is outside the explicit site")?;
            let enterprise = field(profile, &["enterpriseId", "enterprise_id", "enterpriseID"])
                .unwrap_or_default();
            if !enterprise.is_empty() {
                return Err("enterprise accounts are not enabled".into());
            }
            let expires = auth
                .get("expiresAt")
                .or_else(|| auth.get("expires_at"))
                .and_then(|value| value.as_i64().or_else(|| value.as_str()?.parse().ok()))
                .filter(|value| *value > 0)
                .map(|value| {
                    if value < 10_000_000_000 {
                        value.saturating_mul(1000)
                    } else {
                        value
                    }
                });
            let input: UpsertAccountInput = serde_json::from_value(json!({
                "id":buddy_account_id(product, site, &uid, &enterprise)?,
                "providerType":product.as_str(),"accessToken":access,"refreshToken":refresh,
                "tokenType":"Bearer","expiresAt":expires,
                "email":field(profile, &["email"]),
                "profile":{"site":site,"domain":domain,"uid":uid,"enterpriseId":enterprise,
                    "name":crate::domain::codebuddy::buddy_display_field(profile, &["name", "userName", "user_name"]),
                    "nickname":crate::domain::codebuddy::buddy_display_field(profile, &["nickname", "nickName"]),
                    "phoneNumber":crate::domain::codebuddy::buddy_display_field(profile, &["phoneNumber", "phone_number", "phone", "mobile"]),
                    "email":field(profile, &["email"]).unwrap_or_default(),
                    "productPlatform":policy.auth_platform},
                "raw":{"source":"explicit_buddy_import"}
            }))
            .map_err(|_| "invalid normalized credential input")?;
            if !identities.insert(input.id.clone()) {
                return Err("duplicate account identity in import payload".into());
            }
            Ok(input)
        })
        .enumerate()
        .map(|(index, result)| result.map_err(|error: BuddyImportError| BuddyImportError {
            reason: format!("accounts[{index}] {}", error.reason),
            ..error
        }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buddy_import_preserves_display_metadata_without_changing_stable_account_id() {
        for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
            let payload = json!({"account":{"uid":"same-user","name":"Name","nickname":"昵称","mobile":"13800000000"},
                "auth":{"accessToken":"access","refreshToken":"refresh","domain":"www.codebuddy.cn"}});
            let imported = normalize_buddy_import(product, CodeBuddySite::Cn, &payload).unwrap();
            assert_eq!(imported[0].profile.as_ref().unwrap()["nickname"], "昵称");
            assert_eq!(
                imported[0].profile.as_ref().unwrap()["phoneNumber"],
                "13800000000"
            );
            let mut changed = payload;
            changed["account"]["nickname"] = json!("Another");
            changed["account"]["mobile"] = json!({"unsupported":"object"});
            let reimported = normalize_buddy_import(product, CodeBuddySite::Cn, &changed).unwrap();
            assert_eq!(imported[0].id, reimported[0].id);
            assert_eq!(reimported[0].profile.as_ref().unwrap()["phoneNumber"], "");
        }
    }

    #[test]
    fn codebuddy_workbuddy_imports_require_product_and_site_and_drop_untrusted_fields() {
        for product in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
            let payload = json!({"account":{"uid":"same-user","email":"test@example.com"},
                "auth":{"accessToken":"access","refreshToken":"refresh","domain":"www.workbuddy.ai","expiresAt":2000000000},
                "input":"never-copy", "extraHeaders":{"X-Domain":"evil.test"}});
            let inputs = normalize_buddy_import(product, CodeBuddySite::Intl, &payload).unwrap();
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].provider_type, product);
            assert!(inputs[0].extra_headers.is_none());
            assert_eq!(inputs[0].expires_at, Some(2000000000000));
            assert!(!inputs[0]
                .raw
                .as_ref()
                .unwrap()
                .to_string()
                .contains("never-copy"));
            assert!(normalize_buddy_import(product, CodeBuddySite::Cn, &payload).is_err());
        }
        assert!(normalize_buddy_import(
            ProviderType::WorkBuddyOAuth,
            CodeBuddySite::Intl,
            &json!({"$wbEncrypted":true})
        )
        .is_err());
        assert!(normalize_buddy_import(
            ProviderType::WorkBuddyOAuth,
            CodeBuddySite::Intl,
            &json!([])
        )
        .is_err());
    }
}
