use axum::{
    body::{Body, Bytes},
    extract::Request,
    http::{header, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use flate2::{write::GzEncoder, Compression};
use http_body::Body as _;
use std::io::Write;

const MAX_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct Visited;

// Compression length can disclose secrets. Only opt in reviewed read models.
// In particular never compress get_provider_credential, get_share_connect_info,
// generate_debug_token, login/OAuth, backup/exports or unknown commands. The
// account and Provider lists below are redacted views, not credential stores.
fn public_json(path: &str) -> bool {
    matches!(
        path,
        "/web-api/context"
            | "/web-api/market/workspace"
            | "/web-api/invoke/list_shares"
            | "/web-api/invoke/get_tunnel_status"
            | "/web-api/invoke/get_client_tunnel"
            | "/web-api/invoke/get_client_tunnel_status"
            | "/web-api/invoke/get_share_health_status"
            | "/web-api/invoke/get_provider_health"
            | "/web-api/invoke/get_provider_bundles"
            | "/web-api/invoke/get_provider_bundle"
            | "/web-api/invoke/get_providers"
            | "/web-api/invoke/get_provider_registry"
            | "/web-api/invoke/get_provider_health_check_config"
            | "/web-api/invoke/get_provider_request_defaults"
            | "/web-api/invoke/get_settings"
            | "/web-api/invoke/auth_list_accounts"
            | "/web-api/invoke/auth_get_checkin"
    ) || path.starts_with("/web-api/usage/")
}

// Keep the original bytes alive for the lifetime of the response. Dashboard
// bodies own the report admission slot and memory reservation.
struct Compressed {
    data: Vec<u8>,
    _original: Bytes,
}

impl AsRef<[u8]> for Compressed {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

fn encode(original: Bytes) -> std::io::Result<Bytes> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&original)?;
    Ok(Bytes::from_owner(Compressed {
        data: encoder.finish()?,
        _original: original,
    }))
}

pub(crate) async fn compress(request: Request, next: Next) -> Response {
    let eligible = request.method() != Method::HEAD
        && !request.headers().contains_key(header::UPGRADE)
        && public_json(request.uri().path());
    let gzip = super::assets::accepts_gzip(request.headers());
    let mut response = next.run(request).await;
    #[cfg(test)]
    response.extensions_mut().insert(Visited);
    let headers = response.headers();
    // Only the registered finite JSON handlers return an exact body size.
    // Never read a stream to discover its size or trust a Content-Length hint.
    if !eligible
        || !response.status().is_success()
        || response.status() == StatusCode::NO_CONTENT
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key(header::CONTENT_DISPOSITION)
        || !headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| {
                s.split(';')
                    .next()
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
            })
        || !response
            .body()
            .size_hint()
            .exact()
            .is_some_and(|n| (1024..=MAX_BYTES as u64).contains(&n))
    {
        return response;
    }
    response.headers_mut().append(
        header::VARY,
        header::HeaderValue::from_static("Accept-Encoding"),
    );
    if !gzip {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(original) = axum::body::to_bytes(body, MAX_BYTES).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let input = original.clone();
    let body = match tokio::task::spawn_blocking(move || encode(input)).await {
        Ok(Ok(encoded)) => {
            parts.headers.insert(
                header::CONTENT_ENCODING,
                header::HeaderValue::from_static("gzip"),
            );
            parts
                .headers
                .insert(header::CONTENT_LENGTH, encoded.len().into());
            encoded
        }
        _ => original,
    };
    Response::from_parts(parts, Body::from(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Router};
    use std::io::Read;
    use tower::ServiceExt;

    async fn sample(
        path: &str,
        accept: &str,
        body: Body,
        extra: Option<(header::HeaderName, &'static str)>,
    ) -> Response {
        let app = Router::new()
            .route(
                "/*path",
                get(move |request: Request| {
                    let mut response = Response::new(request.into_body());
                    response.headers_mut().insert(
                        header::CONTENT_TYPE,
                        "application/json; charset=utf-8".parse().unwrap(),
                    );
                    response
                        .headers_mut()
                        .insert(header::VARY, "Origin".parse().unwrap());
                    if let Some((key, value)) = extra.clone() {
                        response.headers_mut().insert(key, value.parse().unwrap());
                    }
                    async move { response }
                }),
            )
            .layer(axum::middleware::from_fn(compress));
        app.oneshot(
            Request::builder()
                .uri(path)
                .header(header::ACCEPT_ENCODING, accept)
                .body(body)
                .unwrap(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn negotiates_json_gzip_and_preserves_vary() {
        let path = "/web-api/invoke/list_shares";
        let data = format!("\"{}\"", "x".repeat(1022));
        let response = sample(path, "br, GZip;q=0.7", Body::from(data.clone()), None).await;
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        let vary: Vec<_> = response
            .headers()
            .get_all(header::VARY)
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(vary, ["Origin", "Accept-Encoding"]);
        let length = response.headers()[header::CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(body.len(), length);
        let mut decoded = String::new();
        flate2::read::GzDecoder::new(&body[..])
            .read_to_string(&mut decoded)
            .unwrap();
        assert_eq!(decoded, data);
        for accept in ["", "br", "gzip;q=0, br"] {
            let response = sample(path, accept, Body::from(data.clone()), None).await;
            assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap(),
                data
            );
        }
    }

    #[tokio::test]
    async fn skips_private_streamed_encoded_and_out_of_range_bodies() {
        let path = "/web-api/context";
        let large = || Body::from(vec![0u8; 2048]);
        for private in [
            "/web-api/auth/methods",
            "/web-api/invoke/get_provider_credential",
            "/web-api/invoke/get_share_connect_info",
            "/web-api/invoke/generate_debug_token",
            "/web-api/market/token",
            "/web-api/invoke/new_unknown",
        ] {
            assert!(!sample(private, "gzip", large(), None)
                .await
                .headers()
                .contains_key(header::CONTENT_ENCODING));
        }
        let stream =
            Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());
        for body in [
            Body::from(vec![0u8; 1023]),
            Body::from(vec![0u8; 8 * 1024 * 1024 + 1]),
            stream,
        ] {
            assert!(!sample(path, "gzip", body, None)
                .await
                .headers()
                .contains_key(header::CONTENT_ENCODING));
        }
        for extra in [
            (header::CONTENT_DISPOSITION, "attachment"),
            (header::CONTENT_TYPE, "text/event-stream"),
        ] {
            assert!(!sample(path, "gzip", large(), Some(extra))
                .await
                .headers()
                .contains_key(header::CONTENT_ENCODING));
        }
        assert_eq!(
            sample(
                path,
                "gzip",
                large(),
                Some((header::CONTENT_ENCODING, "br"))
            )
            .await
            .headers()[header::CONTENT_ENCODING],
            "br"
        );
    }
}
