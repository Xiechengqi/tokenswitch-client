use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use http_body::{Body as HttpBody, Frame, SizeHint};

use super::ApiError;
use crate::infra::resources::{self, Permit, Work};

pub(super) fn busy(_: resources::Busy) -> ApiError {
    ApiError::service_unavailable_code(
        "tokenswitch_client_capacity",
        "Client working memory is busy. Retry later.",
    )
}

// Select only read-only internal handlers. Their signature, binding, replay
// check and route-specific authentication still run. In particular, model
// probes can dispatch upstream and must stay in the inference pool.
pub(super) fn control_read(request: &Request) -> bool {
    request.method() == axum::http::Method::GET
        && matches!(
            request.uri().path(),
            "/_share-router/health"
                | "/_share-router/supplier-models"
                | "/_share-router/share-runtime"
                | "/_share-router/request-logs"
        )
}

pub(super) fn admit(
    state: &crate::state::ServerState,
    request: &mut Request,
    limit: usize,
) -> Result<Option<Arc<Permit>>, StatusCode> {
    admit_upload(state, request, limit, None)
}

pub(super) fn admit_upload(
    state: &crate::state::ServerState,
    request: &mut Request,
    limit: usize,
    original: Option<usize>,
) -> Result<Option<Arc<Permit>>, StatusCode> {
    if original.is_some_and(|size| size > limit)
        || request.body().size_hint().lower() > limit as u64
        || request
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|n| n > limit as u64)
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if control_read(request) {
        return resources::start(Work::Control)
            .map(|permit| Some(Arc::new(permit)))
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE);
    }
    let wire = request
        .body()
        .size_hint()
        .upper()
        .unwrap_or(limit as u64)
        .min(limit as u64);
    let permit = Arc::new(
        resources::start_with_body(
            Work::Inference,
            (wire as usize).max(original.unwrap_or_default()),
        )
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
    );
    if crate::self_update::restart::draining(&state.market_workspace.root) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    // Only a successful upgrade may extend the lease beyond the HTTP body.
    // A client-supplied Upgrade header alone has no effect on admission.
    request.extensions_mut().insert(permit.clone());
    Ok(Some(permit))
}

pub(super) fn reject(status: StatusCode) -> Response {
    if status == StatusCode::SERVICE_UNAVAILABLE {
        busy(resources::Busy).into_response()
    } else {
        status.into_response()
    }
}

pub(super) fn hold(response: Response, permit: Option<Arc<Permit>>) -> Response {
    match permit {
        None => response,
        Some(permit) => response.map(|inner| {
            Body::new(LeasedBody {
                inner,
                _permit: permit,
            })
        }),
    }
}

/// Verified Web ingress only. Hold the stream slot until the response body
/// goes away, including downstream disconnects and delegated session expiry.
pub(super) async fn web_stream(request: Request, next: axum::middleware::Next) -> Response {
    if request.method() != axum::http::Method::GET {
        return next.run(request).await;
    }
    let event = match request.uri().path() {
        "/web-api/events" => true,
        "/web-api/terminal/stream"
        | "/web-api/admin/upgrade/stream"
        | "/web-api/debug/upgrade/stream" => false,
        _ => return next.run(request).await,
    };
    let Some(permit) = resources::web_stream(event) else {
        metrics::counter!("tokenswitch_client_web_stream_busy_total").increment(1);
        return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "2")],
            axum::Json(serde_json::json!({"code":"client_web_busy","message":"Client stream capacity reached"}))).into_response();
    };
    next.run(request).await.map(|inner| {
        Body::new(LeasedBody {
            inner,
            _permit: permit,
        })
    })
}

// Preserve trailers, exact length and audit finalization. Stream cancellation
// drops the inner body before handing its capacity to another request.
struct LeasedBody<P> {
    inner: Body,
    _permit: P,
}

impl<P: Unpin> HttpBody for LeasedBody<P> {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

/// Move the lease into the blocking job. Aborting the caller drops the
/// JoinHandle but Argon2 continues until it has cleaned up its working set.
pub(crate) async fn hash_work<T: Send + 'static>(
    previous: Option<&str>,
    compute: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    let cost = resources::password_cost(previous);
    if cost > resources::limits().transient {
        return Err(ApiError::service_unavailable_code(
            "tokenswitch_hash_capacity",
            "Stored Argon2 parameters exceed the available working memory. Use a larger maintenance host.",
        ));
    }
    let permit = resources::password(cost).await.map_err(busy)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        compute()
    })
    .await
    .map_err(ApiError::internal)
}

pub(crate) async fn recheck<'a>(
    state: &'a crate::state::ServerState,
    snapshot: &crate::domain::settings::config::ServerConfig,
) -> Result<tokio::sync::RwLockReadGuard<'a, crate::domain::settings::config::ServerConfig>, ApiError>
{
    let guard = state.config.read().await;
    if !guard.same_credentials(snapshot) {
        return Err(ApiError::unauthorized(
            "credentials changed, retry authentication",
        ));
    }
    Ok(guard)
}

/// Independent Router connection pools must not pin both SSH bridges after
/// their HTTP responses finish. These markers only affect HTTP/1 reuse.
/// Authorization and admission still belong to the inner service.
pub(crate) async fn finish_tunnel_http(request: Request, next: axum::middleware::Next) -> Response {
    tunnel_response(
        request,
        next,
        crate::clients::router::tunnel::tunnel_http_reuse_available,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn finish_busy_tunnel(request: Request, next: axum::middleware::Next) -> Response {
    tunnel_response(request, next, || false).await
}

async fn tunnel_response(
    request: Request,
    next: axum::middleware::Next,
    can_reuse: impl FnOnce() -> bool,
) -> Response {
    use crate::clients::router::ingress::INGRESS_CONTEXT_HEADER;
    use axum::http::Version;

    let close = matches!(request.version(), Version::HTTP_10 | Version::HTTP_11)
        && (request.headers().contains_key(INGRESS_CONTEXT_HEADER)
            || request.headers().contains_key("x-ctl-signature")
            || request.uri().path().starts_with("/_share-router/"));
    let mut response = next.run(request).await;
    if close && response.status() != StatusCode::SWITCHING_PROTOCOLS && !can_reuse() {
        response.headers_mut().insert(
            header::CONNECTION,
            header::HeaderValue::from_static("close"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::Version, middleware, Router};
    use tower::ServiceExt;

    #[tokio::test]
    async fn tunnel_close_preserves_upgrades_local_reuse_and_http2() {
        let service = Router::new()
            .fallback(|req: Request| async move {
                if req.uri().path() == "/upgrade" {
                    (
                        StatusCode::SWITCHING_PROTOCOLS,
                        [(header::CONNECTION, "Upgrade")],
                    )
                        .into_response()
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                }
            })
            .layer(middleware::from_fn(finish_busy_tunnel));
        for (path, version, marker, expected) in [
            ("/", Version::HTTP_11, "", None),
            ("/_share-router/health", Version::HTTP_11, "", Some("close")),
            ("/", Version::HTTP_10, "x-ctl-signature", Some("close")),
            (
                "/",
                Version::HTTP_11,
                "x-tokenswitch-ingress-context",
                Some("close"),
            ),
            ("/", Version::HTTP_2, "x-tokenswitch-ingress-context", None),
            (
                "/upgrade",
                Version::HTTP_11,
                "x-tokenswitch-ingress-context",
                Some("Upgrade"),
            ),
        ] {
            let mut req = Request::builder().uri(path).version(version);
            if !marker.is_empty() {
                req = req.header(marker, "fixture");
            }
            let response = service
                .clone()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                response
                    .headers()
                    .get(header::CONNECTION)
                    .map(|v| v.to_str().unwrap()),
                expected
            );
        }
    }
}
