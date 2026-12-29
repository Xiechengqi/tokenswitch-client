pub(crate) fn deepseek_hash_v1(data: &[u8]) -> [u8; 32] {
    crate::clients::deepseek::pow::deepseek_hash_v1(data)
}

#[cfg(target_os = "linux")]
mod codex_server_probe;

/// A real Argon2 hash, as an older release would have stored it.
pub(crate) fn fixture_password_hash() -> String {
    crate::domain::settings::config::hash_secret("local-fixture", 8).unwrap()
}

/// Assemble the real API middleware here so the SSH bridge fixture only
/// needs to serve the resulting HTTP service.
pub(crate) fn tunnel_http_fixture_router(finish: bool) -> axum::Router {
    let app = axum::Router::new().fallback(|| async {
        (
            [("content-type", "text/event-stream")],
            "data: one\n\ndata: done\n\n",
        )
    });
    if finish {
        app.layer(axum::middleware::from_fn(
            crate::api::edge::finish_busy_tunnel,
        ))
    } else {
        app
    }
}

pub(crate) fn signed_share_post(
    secret: &str,
    installation: &str,
    share: &str,
    subdomain: &str,
    email: &str,
    path: &str,
    body: &[u8],
) -> axum::http::HeaderMap {
    signed_share_request(
        secret,
        installation,
        share,
        subdomain,
        email,
        "POST",
        path,
        body,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn signed_share_request(
    secret: &str,
    installation: &str,
    share: &str,
    subdomain: &str,
    email: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> axum::http::HeaderMap {
    use crate::clients::router::ingress;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let context = ingress::IngressContext {
        responses_session: None,
        tunnel_zstd_bytes: None,
        token_market: None,
        signature_version: ingress::CURRENT_SIGNATURE_VERSION,
        protocol_epoch: ingress::PROTOCOL_EPOCH.into(),
        router_id: "router.test".into(),
        route_id: format!("share:{share}"),
        installation_id: installation.into(),
        target_lane_id: installation.into(),
        public_host: format!("{subdomain}--client.router.test"),
        share_id: Some(share.into()),
        request_id: format!("codex-image-{:032x}", rand::random::<u128>()),
        user_email: Some(email.into()),
        user_role: None,
        user_country: None,
        is_health_check: false,
        method: method.into(),
        path_and_query: path.into(),
        body_sha256: ingress::body_sha256_hex(body),
        issued_at_ms: chrono::Utc::now().timestamp_millis(),
    };
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&context).unwrap());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(b"tokenswitch-router-ingress-v2\n");
    mac.update(ingress::PROTOCOL_EPOCH.as_bytes());
    mac.update(b"\n");
    mac.update(encoded.as_bytes());
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(ingress::INGRESS_CONTEXT_HEADER, encoded.parse().unwrap());
    headers.insert(
        ingress::INGRESS_SIGNATURE_HEADER,
        URL_SAFE_NO_PAD
            .encode(mac.finalize().into_bytes())
            .parse()
            .unwrap(),
    );
    headers.insert("content-type", "application/json".parse().unwrap());
    headers
}

/// Use the same API routes and ingress middleware for HTTP and WebSocket fixtures.
pub(crate) fn fixture_app_router(state: &crate::state::ServerState) -> axum::Router {
    crate::api::app_router(state.clone())
}

pub(crate) async fn send_fixture_request(
    state: &crate::state::ServerState,
    request: axum::http::Request<axum::body::Body>,
) -> axum::response::Response {
    use tower::ServiceExt;

    fixture_app_router(state).oneshot(request).await.unwrap()
}

pub(crate) async fn record_share_router_capabilities(
    state: &crate::state::ServerState,
    share_contract_version: u16,
    capabilities: &[&str],
) {
    let config = state.config_snapshot().await;
    state
        .record_router_quota_capability(
            &config,
            crate::clients::router::client::RouterShareCapabilities {
                share_contract_version,
                capabilities: capabilities
                    .iter()
                    .map(|capability| (*capability).to_string())
                    .collect(),
            },
        )
        .await;
}
