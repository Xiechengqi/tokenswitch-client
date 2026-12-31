//! Client Web sign-in. A Client has no local password and never takes Router
//! credentials on its own pages: owners sign in on the Router origin, which
//! hands this Client a single-use ticket for a Router-held window credential.
use std::path::Path;

use serde::Serialize;

use crate::domain::settings::config::ServerConfig;

/// Older releases kept local password sessions here.
const LEGACY_SESSIONS_FILE_NAME: &str = "web-auth-sessions.json";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethods {
    pub router_available: bool,
    /// Always false. Kept for older Web bundles and installers.
    pub password_configured: bool,
    pub setup_token_required: bool,
    pub initial_client_setup_required: bool,
    pub owner_email: Option<String>,
    /// `email` means "sign in on the Router". Installers probe for it.
    pub methods: Vec<&'static str>,
}

pub fn auth_methods(config: &ServerConfig) -> AuthMethods {
    let router_available = router_available(config);
    AuthMethods {
        router_available,
        password_configured: false,
        setup_token_required: false,
        initial_client_setup_required: false,
        owner_email: config
            .owner
            .email
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        methods: if router_available {
            vec!["email"]
        } else {
            Vec::new()
        },
    }
}

pub(crate) fn mask_owner_email(email: &str) -> Option<String> {
    let email = crate::domain::settings::config::normalize_email(email).ok()?;
    let (local, domain) = email.split_once('@')?;
    let visible = local.chars().count().saturating_sub(1).min(2);
    let prefix = local.chars().take(visible).collect::<String>();
    let masked = format!("{prefix}•••@{domain}");
    (masked != email).then_some(masked)
}

pub fn router_available(config: &ServerConfig) -> bool {
    config
        .router
        .url
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        && config
            .client
            .tunnel_subdomain
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
}

/// Deletes the password sessions an older release persisted. They can no
/// longer authenticate; removing the file keeps their refresh tokens off disk.
pub fn remove_legacy_sessions(config_dir: &Path) {
    let path = config_dir.join(LEGACY_SESSIONS_FILE_NAME);
    match std::fs::remove_file(&path) {
        Ok(()) => tracing::info!("removed legacy Client password sessions"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "remove legacy Client password sessions failed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::config::{ClientConfig, OwnerConfig, RouterConfig};

    fn test_config(password_hash: Option<&str>) -> ServerConfig {
        let mut config = ServerConfig::empty();
        config.owner = OwnerConfig {
            email: Some("owner@example.com".to_string()),
        };
        config.router = RouterConfig {
            url: Some("https://router.example.com".to_string()),
            domain: Some("router.example.com".to_string()),
            ..RouterConfig::default()
        };
        config.client = ClientConfig {
            tunnel_subdomain: Some("owner".to_string()),
            ..ClientConfig::default()
        };
        config.auth.password_hash = password_hash.map(str::to_owned);
        config
    }

    #[test]
    fn only_router_sign_in_is_offered() {
        let hash = crate::test_support::fixture_password_hash();
        for value in [None, Some("!"), Some(hash.as_str())] {
            let methods = auth_methods(&test_config(value));
            assert!(methods.router_available);
            assert!(!methods.password_configured);
            assert_eq!(methods.methods, ["email"]);
            assert_eq!(methods.owner_email.as_deref(), Some("owner@example.com"));
        }
    }

    #[test]
    fn masked_hint_hides_even_short_addresses() {
        for (email, hint) in [
            ("seller@example.test", "se•••@example.test"),
            ("ab@example.test", "a•••@example.test"),
            ("a@example.test", "•••@example.test"),
        ] {
            assert_eq!(mask_owner_email(email).as_deref(), Some(hint));
        }
        assert!(mask_owner_email("bad@@example.test").is_none());
        assert!(mask_owner_email("se•••@example.test").is_none());
    }

    #[test]
    fn legacy_password_sessions_are_removed() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-web-auth-test-{}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(LEGACY_SESSIONS_FILE_NAME), "[]").unwrap();
        remove_legacy_sessions(&dir);
        assert!(!dir.join(LEGACY_SESSIONS_FILE_NAME).exists());
        remove_legacy_sessions(&dir);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
