//! 把服务异常消息发到用户自己设的渠道。地址和密钥不进日志，也不进错误。
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{json, Value};
use url::Url;

use crate::domain::settings::service_alerts::{AlertChannel, AlertMessage, AlertSendError};
use crate::infra::http::{outbound_client_builder, read_response_body_limited};

const TELEGRAM_API: &str = "https://api.telegram.org";
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

pub(crate) async fn send(
    channel: &AlertChannel,
    message: &AlertMessage,
) -> Result<(), AlertSendError> {
    send_with(channel, message, TELEGRAM_API, SEND_TIMEOUT).await
}

async fn send_with(
    channel: &AlertChannel,
    message: &AlertMessage,
    telegram_api: &str,
    timeout: Duration,
) -> Result<(), AlertSendError> {
    let (address, payload) = match channel {
        AlertChannel::Bark { url } => {
            let mut payload = json!({
                "title": message.title,
                "body": message.body,
                "group": "TokenSwitch",
            });
            if let Some(client) = &message.url {
                payload["url"] = json!(client);
            }
            (url.clone(), payload)
        }
        AlertChannel::Telegram { token, chat_id } => (
            format!("{telegram_api}/bot{token}/sendMessage"),
            json!({
                "chat_id": chat_id,
                "text": message.plain_text(),
                "link_preview_options": { "is_disabled": true },
            }),
        ),
        AlertChannel::Feishu { url } => (
            url.clone(),
            json!({ "msg_type": "text", "content": { "text": message.plain_text() } }),
        ),
        AlertChannel::Wecom { url } | AlertChannel::Dingtalk { url } => (
            url.clone(),
            json!({ "msgtype": "text", "text": { "content": message.plain_text() } }),
        ),
        AlertChannel::Webhook { url } => (
            url.clone(),
            json!({
                "event": message.event.as_str(),
                "title": message.title,
                "text": message.body,
                "url": message.url,
                "services": message.services,
                "sentAtMs": message.sent_at_ms,
            }),
        ),
    };
    let address = Url::parse(&address).map_err(|_| AlertSendError::Address)?;
    let client = outbound_client_builder()
        .and_then(|builder| {
            Ok(builder
                .redirect(reqwest::redirect::Policy::none())
                .timeout(timeout)
                .build()?)
        })
        .map_err(|_| AlertSendError::Unreachable)?;
    let mut response = client
        .post(address)
        .json(&payload)
        .send()
        .await
        .map_err(|error| request_error(&error))?;
    let status = response.status();
    if matches!(channel, AlertChannel::Webhook { .. }) && status.is_success() {
        return Ok(());
    }
    // Chat services answer HTTP 200 and put the real result in the body.
    let body = match read_response_body_limited(&mut response, MAX_RESPONSE_BYTES).await {
        Ok(body) => serde_json::from_slice::<Value>(&body).unwrap_or_default(),
        Err(crate::infra::http::BoundedResponseBodyError::Request(error)) if error.is_timeout() => {
            return Err(AlertSendError::Timeout)
        }
        Err(_) => Value::Null,
    };
    if status.is_success() && accepted(channel, &body) {
        return Ok(());
    }
    Err(refusal(channel, status, &body))
}

fn request_error(error: &reqwest::Error) -> AlertSendError {
    if error.is_timeout() {
        AlertSendError::Timeout
    } else if error.is_builder() {
        AlertSendError::Address
    } else {
        AlertSendError::Unreachable
    }
}

fn accepted(channel: &AlertChannel, body: &Value) -> bool {
    match channel {
        AlertChannel::Bark { .. } => body["code"] == 200,
        AlertChannel::Telegram { .. } => body["ok"] == true,
        AlertChannel::Feishu { .. } => body["code"] == 0 || body["StatusCode"] == 0,
        AlertChannel::Wecom { .. } | AlertChannel::Dingtalk { .. } => body["errcode"] == 0,
        AlertChannel::Webhook { .. } => false,
    }
}

fn refusal(channel: &AlertChannel, status: StatusCode, body: &Value) -> AlertSendError {
    let code = body["errcode"].as_i64().or(body["code"].as_i64());
    match (channel, code) {
        (AlertChannel::Dingtalk { .. }, Some(310000))
        | (AlertChannel::Feishu { .. }, Some(19024)) => return AlertSendError::Keyword,
        (AlertChannel::Dingtalk { .. }, Some(300005))
        | (AlertChannel::Feishu { .. }, Some(19001))
        | (AlertChannel::Wecom { .. }, Some(93000)) => return AlertSendError::Address,
        _ => {}
    }
    match status.as_u16() {
        404 | 410 => AlertSendError::Address,
        200..=299 | 400 | 401 | 403 => AlertSendError::Rejected,
        other => AlertSendError::Status(other),
    }
}

#[cfg(test)]
#[path = "alerts_tests.rs"]
mod tests;
