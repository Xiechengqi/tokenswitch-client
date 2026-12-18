use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct LoginRequest {
    #[serde(default = "default_password_method")]
    pub(in crate::api) method: String,
    #[serde(default)]
    pub(in crate::api) api_token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct LoginResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) token: String,
    pub(in crate::api) token_type: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ApiTokenResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) api_token: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct AuthMeResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) owner_email: Option<String>,
}

fn default_password_method() -> String {
    "password".to_string()
}
