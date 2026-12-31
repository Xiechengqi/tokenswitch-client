use super::*;
use crate::domain::settings::service_alerts::{AlertEvent, AlertService, TroubleReason};
use axum::{
    body::Bytes,
    http::{header, StatusCode as Status, Uri},
    response::IntoResponse,
    routing::any,
    Router,
};
use std::sync::{Arc, Mutex};

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers every request the same way and keeps what it received.
async fn serve(status: Status, body: impl Into<String>) -> (String, Requests) {
    let requests = Requests::default();
    let (seen, body) = (requests.clone(), body.into());
    let app = Router::new().fallback(any(move |uri: Uri, bytes: Bytes| {
        seen.lock().unwrap().push((
            uri.to_string(),
            serde_json::from_slice(&bytes).unwrap_or_default(),
        ));
        let body = body.clone();
        async move { (status, [(header::LOCATION, "/moved")], body).into_response() }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (origin, requests)
}

fn message() -> AlertMessage {
    AlertMessage::new(
        AlertEvent::Down,
        vec![AlertService {
            id: "claude".into(),
            name: "Claude Max".into(),
            reason: TroubleReason::Login,
            since_ms: 1_800_000_000_000,
        }],
        "zh",
        Some("https://demo.router.test".into()),
        1_800_000_300_000,
    )
}

fn channels(origin: &str) -> Vec<AlertChannel> {
    let url = format!("{origin}/hook");
    vec![
        AlertChannel::Bark { url: url.clone() },
        AlertChannel::Telegram {
            token: "123:synthetic".into(),
            chat_id: "-1001".into(),
        },
        AlertChannel::Feishu { url: url.clone() },
        AlertChannel::Wecom { url: url.clone() },
        AlertChannel::Dingtalk { url: url.clone() },
        AlertChannel::Webhook { url },
    ]
}

async fn deliver(origin: &str, channel: &AlertChannel) -> Result<(), AlertSendError> {
    send_with(channel, &message(), origin, Duration::from_secs(5)).await
}

#[tokio::test]
async fn each_channel_gets_its_own_request_format() {
    let message = message();
    let text = message.plain_text();
    let link = "https://demo.router.test";
    let expected = [
        (
            r#"{"code":200,"message":"success"}"#,
            "/hook",
            json!({"title": message.title, "body": message.body, "url": link, "group": "TokenSwitch"}),
        ),
        (
            r#"{"ok":true,"result":{}}"#,
            "/bot123:synthetic/sendMessage",
            json!({"chat_id": "-1001", "text": text, "link_preview_options": {"is_disabled": true}}),
        ),
        (
            r#"{"code":0,"msg":"success"}"#,
            "/hook",
            json!({"msg_type": "text", "content": {"text": text}}),
        ),
        (
            r#"{"errcode":0,"errmsg":"ok"}"#,
            "/hook",
            json!({"msgtype": "text", "text": {"content": text}}),
        ),
        (
            r#"{"errcode":0,"errmsg":"ok"}"#,
            "/hook",
            json!({"msgtype": "text", "text": {"content": text}}),
        ),
        (
            "",
            "/hook",
            json!({
                "event": "service.down",
                "title": message.title,
                "text": message.body,
                "url": link,
                "services": [{
                    "id": "claude",
                    "name": "Claude Max",
                    "reason": "login",
                    "sinceMs": 1_800_000_000_000_u64
                }],
                "sentAtMs": 1_800_000_300_000_u64
            }),
        ),
    ];
    for (index, (reply, path, body)) in expected.into_iter().enumerate() {
        let (origin, requests) = serve(Status::OK, reply).await;
        let channel = &channels(&origin)[index];
        assert_eq!(deliver(&origin, channel).await, Ok(()), "{channel:?}");
        assert_eq!(*requests.lock().unwrap(), [(path.to_string(), body)]);
    }
    let (origin, _) = serve(Status::OK, r#"{"StatusCode":0}"#).await;
    assert_eq!(deliver(&origin, &channels(&origin)[2]).await, Ok(()));
}

#[tokio::test]
async fn an_ok_status_with_a_failed_body_is_a_failure() {
    use AlertSendError::{Address, Keyword, Rejected};
    for (index, reply, expected) in [
        (0, r#"{"code":400,"message":"no device"}"#, Rejected),
        (1, r#"{"ok":false,"error_code":400}"#, Rejected),
        (2, r#"{"code":19024,"msg":"Key Words Not Found"}"#, Keyword),
        (2, r#"{"code":19001,"msg":"param invalid"}"#, Address),
        (2, r#"{"code":9499,"msg":"Bad Request"}"#, Rejected),
        (
            3,
            r#"{"errcode":93000,"errmsg":"invalid webhook url"}"#,
            Address,
        ),
        (
            4,
            r#"{"errcode":310000,"errmsg":"keywords not in content"}"#,
            Keyword,
        ),
        (
            4,
            r#"{"errcode":300005,"errmsg":"token is not exist"}"#,
            Address,
        ),
        // A login page or an empty answer is not a delivery either.
        (0, "<html></html>", Rejected),
        (4, "", Rejected),
    ] {
        let (origin, _) = serve(Status::OK, reply).await;
        let result = deliver(&origin, &channels(&origin)[index]).await;
        assert_eq!(result, Err(expected), "{reply}");
    }
}

#[tokio::test]
async fn http_errors_and_redirects_are_failures_for_every_channel() {
    use AlertSendError::{Address, Rejected};
    for (status, expected) in [
        (Status::NOT_FOUND, Address),
        (Status::UNAUTHORIZED, Rejected),
        (Status::BAD_GATEWAY, AlertSendError::Status(502)),
        (Status::FOUND, AlertSendError::Status(302)),
    ] {
        let (origin, requests) = serve(status, r#"{"ok":true,"code":0,"errcode":0}"#).await;
        for channel in channels(&origin) {
            assert_eq!(deliver(&origin, &channel).await, Err(expected));
        }
        // Redirects are not followed.
        assert_eq!(requests.lock().unwrap().len(), 6);
    }
}

#[tokio::test]
async fn an_oversized_answer_is_not_read_as_success() {
    let body = format!(
        r#"{{"ok":true,"pad":"{}"}}"#,
        "a".repeat(MAX_RESPONSE_BYTES)
    );
    let (origin, _) = serve(Status::OK, body).await;
    let result = deliver(&origin, &channels(&origin)[1]).await;
    assert_eq!(result, Err(AlertSendError::Rejected));
}

#[tokio::test]
async fn unreachable_and_silent_servers_are_told_apart() {
    // Reserved without listening, so nothing else can take the port.
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let origin = format!("http://{}", closed.local_addr().unwrap());
    let result = deliver(&origin, &channels(&origin)[5]).await;
    assert_eq!(result, Err(AlertSendError::Unreachable));

    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", silent.local_addr().unwrap());
    let result = send_with(
        &channels(&origin)[5],
        &message(),
        &origin,
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(result, Err(AlertSendError::Timeout));
}
