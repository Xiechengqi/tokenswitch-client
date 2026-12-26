//! Anonymous model-list probes for the signed Client Market check.
use crate::infra::http::{outbound_client_builder, read_response_body_limited};
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;

const OPENAI_URL: &str = "https://api.openai.com/v1/models";
const CLAUDE_URL: &str = "https://api.anthropic.com/v1/models";
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY: usize = 16 * 1024;

#[derive(Clone, Copy)]
enum Service {
    OpenAi,
    Claude,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Reach {
    Ok,
    Blocked,
    #[default]
    Unknown,
}

#[derive(Default, Serialize)]
pub(super) struct AiReach {
    openai: Reach,
    claude: Reach,
}

fn classify(service: Service, status: u16, body: &[u8]) -> Reach {
    if body.len() > MAX_BODY || !matches!(status, 401 | 403) {
        return Reach::Unknown;
    }
    let Ok(json) = serde_json::from_slice::<Value>(body) else {
        return Reach::Unknown;
    };
    let error = &json["error"];
    match (service, status) {
        (Service::OpenAi, 401) if error["type"] == "invalid_request_error" => Reach::Ok,
        (Service::OpenAi, 403) if error["code"] == "unsupported_country_region_territory" => {
            Reach::Blocked
        }
        (Service::Claude, 401) if error["type"] == "authentication_error" => Reach::Ok,
        (Service::Claude, 403)
            if error["type"] == "forbidden" && error["message"] == "Request not allowed" =>
        {
            Reach::Blocked
        }
        _ => Reach::Unknown,
    }
}

pub(super) async fn detect(deadline: Instant) -> AiReach {
    let deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
    let Ok(builder) = outbound_client_builder() else {
        return AiReach::default();
    };
    detect_at(builder, OPENAI_URL, CLAUDE_URL, deadline).await
}

async fn detect_at(
    builder: reqwest::ClientBuilder,
    openai_url: &str,
    claude_url: &str,
    deadline: Instant,
) -> AiReach {
    let Ok(client) = builder.redirect(reqwest::redirect::Policy::none()).build() else {
        return AiReach::default();
    };
    let (openai, claude) = tokio::join!(
        probe(&client, Service::OpenAi, openai_url, deadline),
        probe(&client, Service::Claude, claude_url, deadline),
    );
    AiReach { openai, claude }
}

async fn probe(client: &reqwest::Client, service: Service, url: &str, deadline: Instant) -> Reach {
    let request = async {
        let mut request = client.get(url);
        if matches!(service, Service::Claude) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        let mut response = request.send().await.ok()?;
        let status = response.status().as_u16();
        if !matches!(status, 401 | 403) {
            return None;
        }
        let body = read_response_body_limited(&mut response, MAX_BODY)
            .await
            .ok()?;
        Some(classify(service, status, &body))
    };
    // Separate timeouts preserve a completed result if the other body stalls.
    tokio::time::timeout_at(deadline, request)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body, extract::Request, http::StatusCode, response::Redirect, routing::get, Router,
    };
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Barrier;

    const OPENAI_AUTH: &str = r#"{"error":{"type":"invalid_request_error","message":"Missing bearer or basic authentication in header","code":null}}"#;
    const OPENAI_BLOCK: &str = r#"{"error":{"code":"unsupported_country_region_territory"}}"#;
    const CLAUDE_AUTH: &str = r#"{"type":"error","error":{"type":"authentication_error","message":"x-api-key header is required"}}"#;
    const CLAUDE_BLOCK: &str = r#"{"error":{"type":"forbidden","message":"Request not allowed"}}"#;

    #[test]
    fn recognizes_only_matching_service_status_and_error_fields() {
        for (service, other, auth, block) in [
            (Service::OpenAi, Service::Claude, OPENAI_AUTH, OPENAI_BLOCK),
            (Service::Claude, Service::OpenAi, CLAUDE_AUTH, CLAUDE_BLOCK),
        ] {
            assert_eq!(classify(service, 401, auth.as_bytes()), Reach::Ok);
            assert_eq!(classify(service, 403, block.as_bytes()), Reach::Blocked);
            assert_eq!(classify(other, 401, auth.as_bytes()), Reach::Unknown);
            assert_eq!(classify(other, 403, block.as_bytes()), Reach::Unknown);
            assert_eq!(classify(service, 401, block.as_bytes()), Reach::Unknown);
            assert_eq!(classify(service, 403, auth.as_bytes()), Reach::Unknown);
            for status in [200, 302, 429, 500, 503] {
                assert_eq!(classify(service, status, block.as_bytes()), Reach::Unknown);
                assert_eq!(classify(service, status, auth.as_bytes()), Reach::Unknown);
            }
            for status in [401, 403] {
                for body in [
                    "",
                    "{}",
                    r#"{"error":{}}"#,
                    "<html>Cloudflare: Just a moment...</html>",
                ] {
                    assert_eq!(classify(service, status, body.as_bytes()), Reach::Unknown);
                }
            }
        }
    }

    #[test]
    fn rejects_generic_forbidden_messages_and_oversize_valid_json() {
        let no_code = br#"{"error":{"message":"unsupported_country_region_territory"}}"#;
        assert_eq!(classify(Service::OpenAi, 403, no_code), Reach::Unknown);
        let other_denial = br#"{"error":{"type":"forbidden","message":"Permission denied"}}"#;
        assert_eq!(classify(Service::Claude, 403, other_denial), Reach::Unknown);
        let mut body = OPENAI_BLOCK.as_bytes().to_vec();
        body.resize(MAX_BODY, b' ');
        assert_eq!(classify(Service::OpenAi, 403, &body), Reach::Blocked);
        body.push(b' ');
        assert_eq!(classify(Service::OpenAi, 403, &body), Reach::Unknown);
    }

    async fn detect_locally(app: Router, budget: Duration) -> AiReach {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = detect_at(
            crate::infra::http::direct_client_builder(),
            &format!("{origin}/openai"),
            &format!("{origin}/claude"),
            Instant::now() + budget,
        )
        .await;
        server.abort();
        result
    }

    #[tokio::test]
    async fn both_anonymous_probes_start_before_either_responds() {
        let barrier = Arc::new(Barrier::new(2));
        let app = Router::new().fallback(get(move |request: Request| {
            let barrier = barrier.clone();
            async move {
                assert!(request.uri().query().is_none());
                for name in [
                    "authorization",
                    "x-api-key",
                    "cookie",
                    "openai-organization",
                    "openai-project",
                ] {
                    assert!(!request.headers().contains_key(name));
                }
                barrier.wait().await;
                match request.uri().path() {
                    "/openai" => (StatusCode::UNAUTHORIZED, OPENAI_AUTH),
                    "/claude" => (StatusCode::FORBIDDEN, CLAUDE_BLOCK),
                    _ => panic!("unexpected probe path"),
                }
            }
        }));
        let reach = detect_locally(app, PROBE_TIMEOUT).await;
        assert_eq!(json!(reach), json!({"openai":"ok", "claude":"blocked"}));
    }

    #[tokio::test]
    async fn stalled_body_times_out_without_losing_the_other_result() {
        let app = Router::new()
            .route(
                "/openai",
                get(|| async {
                    let body = Body::from_stream(async_stream::stream! {
                        yield Ok::<_, std::io::Error>(OPENAI_AUTH);
                        std::future::pending::<()>().await;
                    });
                    (StatusCode::UNAUTHORIZED, body)
                }),
            )
            .route(
                "/claude",
                get(|| async { (StatusCode::UNAUTHORIZED, CLAUDE_AUTH) }),
            );
        let budget = Duration::from_millis(500);
        let start = Instant::now();
        let reach = tokio::time::timeout(Duration::from_secs(2), detect_locally(app, budget))
            .await
            .expect("timeout must include reading the body");
        assert!(start.elapsed() >= budget);
        assert_eq!(json!(reach), json!({"openai":"unknown", "claude":"ok"}));
    }

    #[tokio::test]
    async fn redirects_and_oversize_streams_are_unknown() {
        let app = Router::new()
            .route("/openai", get(|| async { Redirect::temporary("/auth") }))
            .route(
                "/auth",
                get(|| async { (StatusCode::UNAUTHORIZED, OPENAI_AUTH) }),
            )
            .route(
                "/claude",
                get(|| async {
                    let body = Body::from_stream(async_stream::stream! {
                        yield Ok::<_, std::io::Error>(CLAUDE_BLOCK.to_owned());
                        yield Ok(" ".repeat(MAX_BODY));
                    });
                    (StatusCode::FORBIDDEN, body)
                }),
            );
        let reach = detect_locally(app, PROBE_TIMEOUT).await;
        assert_eq!(
            json!(reach),
            json!({"openai":"unknown", "claude":"unknown"})
        );
    }
}
