use super::*;
use crate::state::tests::{configure_registered_test_router, isolate_reset_test_http, test_state};
use axum::{http::StatusCode, routing::post, Json, Router};
use serde_json::json;
use tokio::time::{pause, resume};

async fn fixture(
    during_registration: Option<watch::Sender<()>>,
    responses: Vec<StatusCode>,
) -> (ServerState, tokio::task::JoinHandle<()>) {
    let responses = Arc::new(Mutex::new(responses.into_iter()));
    let app = Router::new()
        .route(
            "/v1/installations/register",
            post(move || {
                if let Some(web) = &during_registration {
                    web.send_replace(());
                }
                async { StatusCode::BAD_GATEWAY }
            }),
        )
        .route(
            "/v1/installations/heartbeat",
            post(move || {
                let status = responses.lock().unwrap().next().unwrap();
                async move {
                    (
                        status,
                        Json(json!({"capabilities": ["providerIdentityV1"]})),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = test_state();
    configure_registered_test_router(&state, &url, "heartbeat-test").await;
    isolate_reset_test_http(&state).await;
    state
        .mutate_config_immediate(|config| {
            config.owner.email = Some("owner@example.com".into());
            Ok(())
        })
        .await
        .unwrap();
    (state, server)
}

#[tokio::test]
async fn activation_during_registration_or_after_failure_restores_capabilities_immediately() {
    for early in [true, false] {
        let (web, mut changes) = watch::channel(());
        let (state, server) = fixture(
            early.then(|| web.clone()),
            vec![StatusCode::BAD_GATEWAY, StatusCode::OK],
        )
        .await;
        if !early {
            state
                .tunnels
                .stop(&tunnel::client_tunnel_key(), "stopped")
                .await;
        }
        assert!(!refresh_router_installation_registration(&state).await);
        let (mut failures, mut warning) = (0, None);
        assert!(run_installation_heartbeat_once(&state, &mut failures, &mut warning).await);
        assert_eq!(failures, 1);
        assert!(!state.router_supports_provider_identity().await);

        // Only the scheduler runs on virtual time, never the loopback HTTP transport.
        pause();
        let start = Instant::now();
        let (retry, ()) = tokio::join!(
            wait_for_heartbeat(&state, &mut changes, 60, true, failures, None),
            async {
                if !early {
                    sleep(Duration::from_secs(3)).await;
                    let spec =
                        client_tunnel_spec_id(&state, &tunnel::local_forward_addr(state.bind_addr))
                            .await;
                    state.tunnels.mock_active_client_tunnel(spec).await;
                    web.send_replace(());
                }
            }
        );
        assert_eq!(start.elapsed().as_secs(), if early { 0 } else { 3 });
        assert_eq!(retry, None);
        assert!(!changes.has_changed().unwrap());
        resume();

        assert!(run_installation_heartbeat_once(&state, &mut failures, &mut warning).await);
        assert_eq!(failures, 0);
        assert!(state.router_supports_provider_identity().await);
        server.abort();
    }
}

#[tokio::test]
async fn repeated_404s_back_off_despite_wakeups_and_success_restores_the_interval() {
    let (web, mut changes) = watch::channel(());
    let mut responses = vec![StatusCode::NOT_FOUND; 7];
    responses.push(StatusCode::OK);
    let (state, server) = fixture(None, responses).await;
    let (mut failures, mut warning, mut retry) = (0, None, None);
    assert!(run_installation_heartbeat_once(&state, &mut failures, &mut warning).await);
    web.send_replace(());
    pause();
    let start = Instant::now();
    assert_eq!(
        wait_for_heartbeat(&state, &mut changes, 60, true, failures, None).await,
        None
    );
    assert_eq!(start.elapsed(), Duration::ZERO);
    resume();

    for expected in [5, 10, 20, 40, 60, 60, 60] {
        assert!(run_installation_heartbeat_once(&state, &mut failures, &mut warning).await);
        pause();
        let start = Instant::now();
        if failures > 0 {
            state.installation_heartbeat_wakeup.notify_one();
        }
        retry = wait_for_heartbeat(&state, &mut changes, 60, true, failures, retry).await;
        assert_eq!(retry, (failures > 0).then_some(expected));
        assert!(start.elapsed().as_secs().abs_diff(expected) <= (expected / 10).max(1));
        resume();
    }
    assert_eq!(failures, 0);
    assert_eq!(heartbeat_wait_secs(15, true, Some(10)), 15);
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn healthy_reconnections_and_disconnected_failures_keep_the_normal_interval() {
    let state = test_state();
    configure_registered_test_router(&state, "http://127.0.0.1:9", "healthy").await;
    let (web, mut changes) = watch::channel(());
    let start = Instant::now();
    tokio::join!(
        wait_for_heartbeat(&state, &mut changes, 60, true, 0, Some(20)),
        async {
            for _ in 0..3 {
                sleep(Duration::from_secs(1)).await;
                web.send_replace(());
            }
        }
    );
    assert!((54..=66).contains(&start.elapsed().as_secs()));
    assert!(!changes.has_changed().unwrap());
    state
        .tunnels
        .stop(&tunnel::client_tunnel_key(), "stopped")
        .await;
    let start = Instant::now();
    assert_eq!(
        wait_for_heartbeat(&state, &mut changes, 60, true, 1, Some(5)).await,
        None
    );
    assert!((54..=66).contains(&start.elapsed().as_secs()));
}
