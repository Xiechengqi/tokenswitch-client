use super::client::{
    deepseek_multipart_base_headers, detect_waf_challenge, ensure_ok, read_bounded_body,
    sanitized_upstream_message, DeepSeekClientError, DeepSeekWebClient,
};
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub(crate) const UPLOAD_FILE_TARGET_PATH: &str = "/api/v0/file/upload_file";
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const FETCH_FILES_TIMEOUT: Duration = Duration::from_secs(20);
const FETCH_FILES_POLL_DEADLINE: Duration = Duration::from_secs(60);
const FETCH_FILES_POLL_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeepSeekUploadInput {
    pub bytes: bytes::Bytes,
    pub filename: String,
    pub mime_type: String,
    pub sha256: [u8; 32],
}

impl DeepSeekWebClient {
    pub(crate) async fn upload_file(
        &self,
        token: &str,
        input: &DeepSeekUploadInput,
        model: &str,
        thinking_enabled: bool,
    ) -> Result<String, DeepSeekClientError> {
        let pow_header = self
            .create_pow_header_for_path(token, UPLOAD_FILE_TARGET_PATH)
            .await?;
        let boundary = format!("----TokenSwitchDeepSeek{}", hex::encode(&input.sha256[..8]));
        let body_bytes = build_multipart_file_body(
            &boundary,
            "file",
            &input.filename,
            &input.mime_type,
            &input.bytes,
        );
        let response = self
            .http_client()
            .post(format!("{}{UPLOAD_FILE_TARGET_PATH}", self.api_base()))
            .headers(deepseek_multipart_base_headers())
            .bearer_auth(token)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("x-ds-pow-response", pow_header)
            .header("x-file-size", input.bytes.len().to_string())
            .header("x-model-type", super::client::model_type(model))
            .header(
                "x-thinking-enabled",
                if thinking_enabled { "true" } else { "false" },
            )
            .body(body_bytes)
            .timeout(UPLOAD_TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .map_err(|error| DeepSeekClientError::Network {
                operation: "upload_file",
                message: error.to_string(),
            })?;
        let status = response.status();
        if let Some(kind) = detect_waf_challenge(status, response.headers()) {
            return Err(DeepSeekClientError::WafChallenge {
                operation: "upload_file",
                kind,
                status_code: status.as_u16(),
            });
        }
        let body = read_bounded_body(response, "upload_file").await?;
        if !status.is_success() {
            return Err(DeepSeekClientError::Upstream {
                operation: "upload_file",
                status_code: status.as_u16(),
                message: sanitized_upstream_message(&body),
            });
        }
        let value: Value =
            serde_json::from_slice(&body).map_err(|error| DeepSeekClientError::Protocol {
                operation: "upload_file",
                message: format!("response is not valid JSON: {error}"),
            })?;
        ensure_ok(&value, "upload_file")?;
        extract_file_id(&value).ok_or_else(|| DeepSeekClientError::Protocol {
            operation: "upload_file",
            message: "response is missing a file id".to_string(),
        })
    }

    pub(crate) async fn wait_files_ready(
        &self,
        token: &str,
        file_ids: &[String],
    ) -> Result<(), DeepSeekClientError> {
        self.wait_files_ready_with_limits(
            token,
            file_ids,
            FETCH_FILES_POLL_DEADLINE,
            FETCH_FILES_POLL_INTERVAL,
        )
        .await
    }

    pub(crate) async fn wait_files_ready_with_limits(
        &self,
        token: &str,
        file_ids: &[String],
        deadline: Duration,
        poll_interval: Duration,
    ) -> Result<(), DeepSeekClientError> {
        let pending: BTreeSet<&str> = file_ids
            .iter()
            .map(String::as_str)
            .filter(|id| !id.trim().is_empty())
            .collect();
        if pending.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        // Repeated file_ids query parameters (never comma-joined).
        let query_pairs: Vec<(&str, &str)> = pending.iter().map(|id| ("file_ids", *id)).collect();
        loop {
            let response = self
                .http_client()
                .get(format!("{}/api/v0/file/fetch_files", self.api_base()))
                .headers(deepseek_multipart_base_headers())
                .bearer_auth(token)
                .query(&query_pairs)
                .timeout(FETCH_FILES_TIMEOUT)
                .send()
                .await
                .map_err(reqwest::Error::without_url)
                .map_err(|error| DeepSeekClientError::Network {
                    operation: "fetch_files",
                    message: error.to_string(),
                })?;
            let status = response.status();
            if let Some(kind) = detect_waf_challenge(status, response.headers()) {
                return Err(DeepSeekClientError::WafChallenge {
                    operation: "fetch_files",
                    kind,
                    status_code: status.as_u16(),
                });
            }
            let body = read_bounded_body(response, "fetch_files").await?;
            if !status.is_success() {
                return Err(DeepSeekClientError::Upstream {
                    operation: "fetch_files",
                    status_code: status.as_u16(),
                    message: sanitized_upstream_message(&body),
                });
            }
            let value: Value =
                serde_json::from_slice(&body).map_err(|error| DeepSeekClientError::Protocol {
                    operation: "fetch_files",
                    message: format!("response is not valid JSON: {error}"),
                })?;
            ensure_ok(&value, "fetch_files")?;
            let files = value
                .pointer("/data/biz_data/files")
                .and_then(Value::as_array)
                .ok_or_else(|| DeepSeekClientError::Protocol {
                    operation: "fetch_files",
                    message: "response is missing files array".to_string(),
                })?;
            let mut ready = BTreeSet::new();
            for entry in files {
                let id = entry
                    .get("id")
                    .or_else(|| entry.get("file_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !pending.contains(id) {
                    continue;
                }
                if let Some(audit) = entry.get("audit_result").and_then(Value::as_str) {
                    let lower = audit.to_ascii_lowercase();
                    if lower.contains("fail") || lower.contains("reject") || lower.contains("block")
                    {
                        return Err(DeepSeekClientError::Protocol {
                            operation: "fetch_files",
                            message: format!("uploaded file {id} rejected by audit: {audit}"),
                        });
                    }
                }
                if let Some(error_code) = entry.get("error_code").and_then(Value::as_i64) {
                    if error_code != 0 {
                        return Err(DeepSeekClientError::Protocol {
                            operation: "fetch_files",
                            message: format!(
                                "uploaded file {id} failed processing with error_code={error_code}"
                            ),
                        });
                    }
                }
                let file_status = entry
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_uppercase();
                match file_status.as_str() {
                    "SUCCESS" => {
                        ready.insert(id.to_string());
                    }
                    "FAILED" | "ERROR" | "REJECTED" => {
                        return Err(DeepSeekClientError::Protocol {
                            operation: "fetch_files",
                            message: format!("uploaded file {id} entered status {file_status}"),
                        });
                    }
                    _ => {}
                }
            }
            if ready.len() == pending.len() {
                return Ok(());
            }
            if started.elapsed() >= deadline {
                return Err(DeepSeekClientError::Protocol {
                    operation: "fetch_files",
                    message: "timed out waiting for uploaded DeepSeek files to become ready"
                        .to_string(),
                });
            }
            tokio::time::sleep(poll_interval).await;
        }
    }
}

fn build_multipart_file_body(
    boundary: &str,
    field_name: &str,
    filename: &str,
    mime_type: &str,
    data: &[u8],
) -> Vec<u8> {
    let safe_filename = filename.replace(['"', '\r', '\n'], "_");
    let safe_mime = mime_type.replace(['\r', '\n'], "");
    let header = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"; filename=\"{safe_filename}\"\r\nContent-Type: {safe_mime}\r\n\r\n"
    );
    let footer = format!("\r\n--{boundary}--\r\n");
    let mut body = Vec::with_capacity(header.len() + data.len() + footer.len());
    body.extend_from_slice(header.as_bytes());
    body.extend_from_slice(data);
    body.extend_from_slice(footer.as_bytes());
    body
}

fn extract_file_id(value: &Value) -> Option<String> {
    value
        .pointer("/data/biz_data/id")
        .or_else(|| value.pointer("/data/biz_data/file_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::deepseek::pow::{deepseek_hash_v1, DeepSeekPowChallenge};
    use axum::extract::RawQuery;
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };

    fn upload_pow_challenge() -> DeepSeekPowChallenge {
        let salt = "upload_test";
        let expire_at = chrono::Utc::now().timestamp() + 60;
        let answer = 11_i64;
        let digest = deepseek_hash_v1(format!("{salt}_{expire_at}_{answer}").as_bytes());
        DeepSeekPowChallenge {
            algorithm: "DeepSeekHashV1".to_string(),
            challenge: hex::encode(digest),
            salt: salt.to_string(),
            expire_at,
            difficulty: answer + 1,
            expire_after: Some(60),
            signature: "upload-sig".to_string(),
            target_path: UPLOAD_FILE_TARGET_PATH.to_string(),
        }
    }

    #[tokio::test]
    async fn upload_and_fetch_files_uses_upload_pow_headers_and_repeated_file_ids() {
        let challenge = upload_pow_challenge();
        let observed_pow_target = Arc::new(Mutex::new(String::new()));
        let observed_query = Arc::new(Mutex::new(String::new()));
        let poll_count = Arc::new(AtomicUsize::new(0));
        let pow_target_route = observed_pow_target.clone();
        let query_route = observed_query.clone();
        let poll_route = poll_count.clone();

        let app = Router::new()
            .route(
                "/api/v0/chat/create_pow_challenge",
                post(move |Json(body): Json<Value>| {
                    let challenge = challenge.clone();
                    let pow_target_route = pow_target_route.clone();
                    async move {
                        *pow_target_route.lock().unwrap() = body
                            .get("target_path")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        Json(json!({
                            "code": 0,
                            "data": {"biz_code": 0, "biz_data": {"challenge": challenge}}
                        }))
                    }
                }),
            )
            .route(
                "/api/v0/file/upload_file",
                post(|headers: HeaderMap| async move {
                    assert!(headers.contains_key("x-ds-pow-response"));
                    assert_eq!(
                        headers.get("x-file-size").and_then(|v| v.to_str().ok()),
                        Some("4")
                    );
                    assert_eq!(
                        headers.get("x-model-type").and_then(|v| v.to_str().ok()),
                        Some("default")
                    );
                    assert_eq!(
                        headers
                            .get("x-thinking-enabled")
                            .and_then(|v| v.to_str().ok()),
                        Some("true")
                    );
                    Json(json!({
                        "code": 0,
                        "data": {"biz_code": 0, "biz_data": {"id": "file-123"}}
                    }))
                }),
            )
            .route(
                "/api/v0/file/fetch_files",
                get(move |RawQuery(query): RawQuery| {
                    let query_route = query_route.clone();
                    let poll_route = poll_route.clone();
                    async move {
                        *query_route.lock().unwrap() = query.unwrap_or_default();
                        let n = poll_route.fetch_add(1, Ordering::SeqCst);
                        let status = if n == 0 { "PENDING" } else { "SUCCESS" };
                        Json(json!({
                            "code": 0,
                            "data": {
                                "biz_code": 0,
                                "biz_data": {
                                    "files": [
                                        {"id": "file-123", "status": status},
                                        {"id": "file-456", "status": status}
                                    ]
                                }
                            }
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = DeepSeekWebClient::with_api_base(&base);
        let file_id = client
            .upload_file(
                "tok",
                &DeepSeekUploadInput {
                    bytes: bytes::Bytes::from_static(b"1234"),
                    filename: "img.png".to_string(),
                    mime_type: "image/png".to_string(),
                    sha256: [1u8; 32],
                },
                "deepseek-v4-pro",
                true,
            )
            .await
            .unwrap();
        assert_eq!(file_id, "file-123");
        assert_eq!(
            observed_pow_target.lock().unwrap().as_str(),
            UPLOAD_FILE_TARGET_PATH
        );

        client
            .wait_files_ready_with_limits(
                "tok",
                &["file-123".to_string(), "file-456".to_string()],
                Duration::from_secs(5),
                Duration::from_millis(10),
            )
            .await
            .unwrap();
        assert_eq!(poll_count.load(Ordering::SeqCst), 2);
        assert_eq!(
            observed_query.lock().unwrap().as_str(),
            "file_ids=file-123&file_ids=file-456"
        );
        server.abort();
    }

    #[tokio::test]
    async fn fetch_files_rejects_audit_failure() {
        let app = Router::new().route(
            "/api/v0/file/fetch_files",
            get(|| async {
                Json(json!({
                    "code": 0,
                    "data": {
                        "biz_code": 0,
                        "biz_data": {
                            "files": [{"id": "file-bad", "status": "PENDING", "audit_result": "reject"}]
                        }
                    }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = DeepSeekWebClient::with_api_base(&base);
        let error = client
            .wait_files_ready_with_limits(
                "tok",
                &["file-bad".to_string()],
                Duration::from_secs(1),
                Duration::from_millis(10),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            DeepSeekClientError::Protocol {
                operation: "fetch_files",
                ..
            }
        ));
        server.abort();
    }
}
