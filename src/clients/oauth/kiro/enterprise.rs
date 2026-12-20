//! Manual loopback hand-off for a remote Kiro administrator.
//! The portal only supplies discovery hints. Only the second, PKCE-bound
//! authorization can supply a code. Neither URL is ever fetched by the server.
use super::{import_credentials_json, response_json, AccountRefreshFailure as Error, KIRO_SCOPES};
use crate::clients::oauth::kiro_device::{
    discover_profile_arn, fetch_usage_limits, find_email_in_value, machine_id_from_refresh_token,
    normalize_region, string_at, DEFAULT_REGION,
};
use crate::domain::accounts::store::UpsertAccountInput;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use reqwest::{Client, Url};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Duration;

const PORTAL_REDIRECT: &str = "http://localhost:3128";
const AWS_REDIRECT: &str = "http://127.0.0.1:3128/oauth/callback";
const EXTERNAL_REDIRECT: &str = "http://localhost:3128/oauth/callback";
pub(crate) const TTL_MS: i64 = 600_000;

#[derive(Clone)]
pub(crate) struct Target {
    pub id: String,
    pub incarnation: u64,
    pub identity: u64,
    pub generation: u64,
}

#[derive(Clone)]
pub(crate) struct Flow {
    pub expires: i64,
    pub target: Option<Target>,
    state: String,
    authorization: Option<Authorization>,
}

impl std::fmt::Debug for Flow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KiroEnterpriseFlow(<redacted>)")
    }
}

#[derive(Clone)]
struct Authorization {
    issuer: String,
    region: String,
    client_id: String,
    secret: Option<String>,
    secret_expiry: Option<i64>,
    scopes: String,
    token_url: String,
    verifier: String,
    redirect: &'static str,
}

pub(crate) enum Step {
    Authorize(String, Box<Flow>),
    Complete(Box<UpsertAccountInput>),
}

fn invalid() -> Error {
    Error::bad_request("invalid or mismatched Kiro organization callback")
}
fn upstream() -> Error {
    Error::bad_gateway("Kiro organization authorization failed")
}
pub(super) fn client() -> Result<Client, Error> {
    crate::infra::http::outbound_client_builder()
        .map_err(|_| upstream())?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| upstream())
}

fn nonce() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub(crate) fn start(now: i64, target: Option<Target>) -> (String, String, Flow) {
    let mut portal = Url::parse("https://app.kiro.dev/signin").expect("fixed portal URL");
    let state = nonce();
    portal.query_pairs_mut().extend_pairs([
        ("redirect_from", "KiroIDE"),
        ("state", &state),
        ("code_challenge", &challenge(&nonce())),
        ("code_challenge_method", "S256"),
        ("redirect_uri", PORTAL_REDIRECT),
    ]);
    (
        format!("kiro-org:{}", nonce()),
        portal.to_string(),
        Flow {
            expires: now.saturating_add(TTL_MS),
            state,
            target,
            authorization: None,
        },
    )
}

fn clean_url(raw: &str) -> Result<Url, Error> {
    if raw.len() > 1024 || raw.contains(['@', '\\', '%']) || raw.chars().any(char::is_whitespace) {
        return Err(invalid());
    }
    let u = Url::parse(raw).map_err(|_| invalid())?;
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(u)
}
fn okta(host: &str) -> bool {
    [
        ".okta.com",
        ".okta-emea.com",
        ".oktapreview.com",
        ".okta-gov.com",
    ]
    .iter()
    .any(|suffix| {
        host.strip_suffix(suffix)
            .is_some_and(|t| !t.is_empty() && !t.contains('.'))
    })
}
pub(super) fn external_url(raw: &str) -> Result<Url, Error> {
    let u = clean_url(raw)?;
    let host = u.host_str().ok_or_else(invalid)?;
    if !matches!(
        host,
        "login.microsoftonline.com" | "login.microsoft.com" | "login.windows.net"
    ) && !okta(host)
    {
        return Err(Error::bad_request("unsupported Kiro organization issuer"));
    }
    Ok(u)
}

fn endpoint(issuer: &str, action: &str) -> Result<Url, Error> {
    let mut u = external_url(issuer)?;
    let segments = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let path = if okta(u.host_str().unwrap_or_default()) {
        match segments.as_slice() {
            [""] => format!("/oauth2/v1/{action}"),
            ["oauth2", id] if !id.is_empty() => format!("/oauth2/{id}/v1/{action}"),
            _ => return Err(invalid()),
        }
    } else {
        match segments.as_slice() {
            [tenant, "v2.0"] if !tenant.is_empty() => format!("/{tenant}/oauth2/v2.0/{action}"),
            [tenant] if !tenant.is_empty() => format!("/{tenant}/oauth2/{action}"),
            _ => return Err(invalid()),
        }
    };
    u.set_path(&path);
    Ok(u)
}
pub(super) fn validate_token_endpoint(issuer: Option<&str>, token: &str) -> Result<(), Error> {
    let u = external_url(token)?;
    if let Some(issuer) = issuer {
        if endpoint(issuer, "token")? != u {
            return Err(invalid());
        }
    } else {
        // Legacy imports contain just the Entra endpoint.
        let parts = u.path().trim_matches('/').split('/').collect::<Vec<_>>();
        if okta(u.host_str().unwrap_or_default())
            || !matches!(parts.as_slice(),[tenant,"oauth2","v2.0","token"]|[tenant,"oauth2","token"] if !tenant.is_empty())
        {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn scope_string(value: Option<&Value>) -> Result<Option<String>, Error> {
    let values = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(s)) => s.split_ascii_whitespace().collect::<Vec<_>>(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|s| s.as_str().ok_or_else(invalid))
            .collect::<Result<_, _>>()?,
        _ => return Err(invalid()),
    };
    let mut result = Vec::new();
    if values.len() > 64 {
        return Err(invalid());
    }
    for item in values {
        if item.is_empty()
            || item.len() > 256
            || !item
                .bytes()
                .all(|c| c.is_ascii_graphic() && !matches!(c, b'"' | b'\\'))
        {
            return Err(invalid());
        }
        if !result.contains(&item) {
            result.push(item);
        }
    }
    let joined = result.join(" ");
    if joined.len() > 2048 {
        return Err(invalid());
    }
    Ok((!joined.is_empty()).then_some(joined))
}

fn callback(flow: &Flow, raw: &str) -> Result<BTreeMap<String, String>, Error> {
    if raw.len() > 16_384 || raw.contains(['\\', '#']) || raw.chars().any(char::is_control) {
        return Err(invalid());
    }
    let expected = flow
        .authorization
        .as_ref()
        .map_or("http://localhost:3128/signin/callback", |a| a.redirect);
    if raw.split_once('?').map(|(base, _)| base) != Some(expected) {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let mut fields = BTreeMap::new();
    for (k, v) in url.query_pairs() {
        if fields.len() >= 24
            || v.len() > 8192
            || v.chars().any(char::is_control)
            || fields.insert(k.into_owned(), v.into_owned()).is_some()
        {
            return Err(invalid());
        }
    }
    // Some portal configurations omit state on the discovery-only redirect.
    // The code callback always requires the exact per-leg state.
    if fields.contains_key("error")
        || fields.get("state").is_some_and(|s| s != &flow.state)
        || (flow.authorization.is_some()
            && (!fields.contains_key("state")
                || fields.get("code").is_none_or(|s| s.trim().is_empty())))
        || (flow.authorization.is_none() && fields.contains_key("code"))
    {
        return Err(invalid());
    }
    Ok(fields)
}

async fn send(request: reqwest::RequestBuilder) -> Result<Value, Error> {
    let response = request.send().await.map_err(|_| upstream())?;
    response_json(response, "Kiro organization authorization").await
}

fn aws_issuer(issuer: &str) -> Result<(), Error> {
    let url = clean_url(issuer)?;
    let host = url.host_str().ok_or_else(invalid)?;
    if (host == "identitycenter.amazonaws.com" && url.path().starts_with("/ssoins-"))
        || (host.ends_with(".awsapps.com") && url.path().trim_end_matches('/') == "/start")
    {
        Ok(())
    } else {
        Err(invalid())
    }
}

async fn authorize(
    http: &Client,
    flow: &mut Flow,
    fields: &BTreeMap<String, String>,
) -> Result<String, Error> {
    let param = |name: &str| {
        fields
            .get(name)
            .map(String::as_str)
            .unwrap_or_default()
            .trim()
    };
    let issuer = param("issuer_url").trim_end_matches('/');
    let region = normalize_region(
        fields
            .get("idc_region")
            .or_else(|| fields.get("region"))
            .map_or(DEFAULT_REGION, String::as_str),
    )
    .map_err(|_| invalid())?;
    let verifier = nonce();
    let aws = param("login_option").eq_ignore_ascii_case("awsidc");
    let (mut url, a) = if aws {
        aws_issuer(issuer)?;
        let origin = format!("https://oidc.{region}.amazonaws.com");
        let reg = send(http.post(format!("{origin}/client/register")).json(&json!({
            "clientName":"Kiro IDE","clientType":"public","issuerUrl":issuer,"scopes":KIRO_SCOPES,
            "grantTypes":["authorization_code","refresh_token"],"redirectUris":[AWS_REDIRECT]
        })))
        .await?;
        let url = Url::parse(&format!("{origin}/authorize")).map_err(|_| invalid())?;
        let token_url = format!("{origin}/token");
        if reg
            .get("authorizationEndpoint")
            .and_then(Value::as_str)
            .is_some_and(|v| v != url.as_str())
            || reg
                .get("tokenEndpoint")
                .and_then(Value::as_str)
                .is_some_and(|v| v != token_url)
        {
            return Err(upstream());
        }
        (
            url,
            Authorization {
                issuer: issuer.into(),
                region,
                client_id: string_at(&reg, &["/clientId"]).ok_or_else(upstream)?,
                secret: Some(string_at(&reg, &["/clientSecret"]).ok_or_else(upstream)?),
                secret_expiry: reg["clientSecretExpiresAt"].as_i64(),
                scopes: KIRO_SCOPES.join(","),
                token_url,
                verifier,
                redirect: AWS_REDIRECT,
            },
        )
    } else {
        if !matches!(
            param("login_option").to_ascii_lowercase().as_str(),
            "" | "external_idp"
        ) {
            return Err(invalid());
        }
        let url = endpoint(issuer, "authorize")?;
        let token_url = endpoint(issuer, "token")?.to_string();
        let client_id = param("client_id");
        if client_id.is_empty() || client_id.len() > 256 {
            return Err(invalid());
        }
        let scopes = scope_string(Some(&json!(param("scopes"))))?
            .unwrap_or_else(|| "openid offline_access".to_string());
        let doc = send(http.get(format!("{issuer}/.well-known/openid-configuration"))).await?;
        if doc["issuer"].as_str().map(|s| s.trim_end_matches('/')) != Some(issuer)
            || doc["authorization_endpoint"] != url.as_str()
            || doc["token_endpoint"] != token_url
        {
            return Err(upstream());
        }
        (
            url,
            Authorization {
                issuer: issuer.into(),
                region,
                client_id: client_id.into(),
                secret: None,
                secret_expiry: None,
                scopes,
                token_url,
                verifier,
                redirect: EXTERNAL_REDIRECT,
            },
        )
    };
    flow.state = nonce();
    url.query_pairs_mut().extend_pairs([
        ("client_id", a.client_id.as_str()),
        ("redirect_uri", a.redirect),
        ("response_type", "code"),
        ("state", &flow.state),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge(&a.verifier)),
        (if aws { "scopes" } else { "scope" }, &a.scopes),
    ]);
    if !aws {
        url.query_pairs_mut().append_pair("response_mode", "query");
        if !param("login_hint").is_empty() {
            url.query_pairs_mut()
                .append_pair("login_hint", param("login_hint"));
        }
    }
    flow.authorization = Some(a);
    Ok(url.to_string())
}

pub(crate) async fn advance(mut flow: Flow, raw: &str, now: i64) -> Result<Step, Error> {
    if now >= flow.expires {
        return Err(invalid());
    }
    let fields = callback(&flow, raw)?;
    let http = client()?;
    let Some(auth) = flow.authorization.take() else {
        let url = authorize(&http, &mut flow, &fields).await?;
        return Ok(Step::Authorize(url, Box::new(flow)));
    };
    let code = &fields["code"];
    let request = http.post(&auth.token_url);
    let token = if let Some(secret) = &auth.secret {
        send(request.json(&json!({"clientId":auth.client_id,"clientSecret":secret,"code":code,"codeVerifier":auth.verifier,"grantType":"authorization_code","redirectUri":auth.redirect}))).await?
    } else {
        send(request.form(&[
            ("client_id", auth.client_id.as_str()),
            ("code", code.as_str()),
            ("code_verifier", &auth.verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", auth.redirect),
            ("scope", &auth.scopes),
        ]))
        .await?
    };
    let access = string_at(&token, &["/access_token", "/accessToken"]).ok_or_else(upstream)?;
    let refresh = string_at(&token, &["/refresh_token", "/refreshToken"])
        .filter(|r| r != &access)
        .ok_or_else(upstream)?;
    let machine = machine_id_from_refresh_token(&refresh);
    let token_type = auth.secret.is_none().then_some("EXTERNAL_IDP");
    let (profile, _) =
        discover_profile_arn(&http, Some(&auth.region), &access, token_type, &machine)
            .await
            .map_err(|_| upstream())?
            .ok_or_else(upstream)?;
    let region = crate::domain::providers::kiro::parse_profile_arn(&profile)
        .ok_or_else(upstream)?
        .region;
    let usage = fetch_usage_limits(
        &http,
        &region,
        Some(&profile),
        &machine,
        &access,
        token_type,
    )
    .await
    .map_err(|_| upstream())?;
    let aws = auth.secret.is_some();
    let expires = token["expires_in"]
        .as_i64()
        .or_else(|| token["expiresIn"].as_i64())
        .filter(|v| *v > 0)
        .map(|n| now.saturating_add(n.saturating_mul(1000)));
    let mut input = import_credentials_json(
        json!({
            "accessToken":access,"refreshToken":refresh,"expiresAt":expires,"authMethod":if aws{"idc"}else{"external_idp"},
            "issuerUrl":auth.issuer,"startUrl":auth.issuer,"authRegion":auth.region,"profileArn":profile,"email":find_email_in_value(&usage),
            "clientId":auth.client_id,"clientSecret":auth.secret,"clientSecretExpiresAt":auth.secret_expiry,
            "tokenEndpoint":(!aws).then_some(auth.token_url),"scopes":(!aws).then_some(auth.scopes)
        }),
        now,
    )?;
    if let Some(raw) = input.raw.as_mut() {
        raw["profileProvenance"] = json!("list_available_profiles");
        raw["importedBy"] = json!("kiro_organization_login");
        raw["userId"] = json!(string_at(
            &usage,
            &["/userInfo/userId", "/userId", "/user_id"]
        ));
        raw["sub"] = json!(string_at(&token, &["/sub"]));
        raw["kiroUsageLimits"] = usage;
    }
    if let Some(profile) = input.profile.as_mut() {
        profile["profileProvenance"] = json!("list_available_profiles");
    }
    Ok(Step::Complete(Box::new(input)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_and_authorization_are_bound_to_distinct_redirects_and_state() {
        let (id, uri, mut flow) = start(123, None);
        let portal = Url::parse(&uri).unwrap();
        assert_eq!(portal.host_str(), Some("app.kiro.dev"));
        assert_eq!(flow.expires, 123 + TTL_MS);
        assert!(!uri.contains(&id));
        let first = format!(
            "{PORTAL_REDIRECT}/signin/callback?state={}&login_option=awsidc",
            flow.state
        );
        assert!(callback(&flow, &first).is_ok());
        for bad in [
            first.replace("localhost", "other.example"),
            first.replace(&flow.state, "wrong"),
            format!("{first}&state=a"),
            format!("{first}&code=secret"),
            format!("{first}#x"),
        ] {
            assert!(callback(&flow, &bad).is_err());
        }
        flow.authorization = Some(Authorization {
            issuer: String::new(),
            client_id: String::new(),
            region: String::new(),
            secret: None,
            secret_expiry: None,
            scopes: String::new(),
            token_url: String::new(),
            verifier: nonce(),
            redirect: EXTERNAL_REDIRECT,
        });
        let next = format!("{EXTERNAL_REDIRECT}?state={}&code=opaque", flow.state);
        assert!(callback(&flow, &next).is_ok());
        for bad in [
            first,
            next.replace(&flow.state, "different"),
            format!("{next}&code=other"),
            next.replace("localhost", "127.0.0.1"),
            format!("{EXTERNAL_REDIRECT}?code=secret"),
        ] {
            assert!(callback(&flow, &bad).is_err());
        }
    }

    #[test]
    fn endpoints_are_pinned_to_an_issuer_and_tenant() {
        for (issuer, token) in [
            (
                "https://acme.okta.com/oauth2/default",
                "https://acme.okta.com/oauth2/default/v1/token",
            ),
            (
                "https://acme.okta-emea.com",
                "https://acme.okta-emea.com/oauth2/v1/token",
            ),
            (
                "https://login.microsoftonline.com/tenant/v2.0",
                "https://login.microsoftonline.com/tenant/oauth2/v2.0/token",
            ),
        ] {
            assert!(validate_token_endpoint(Some(issuer), token).is_ok());
            for bad in [
                token.replace("acme", "evil").replace("tenant", "other"),
                format!("{token}?q=1"),
                token.replace("https://", "http://"),
                token.replace("https://", "https://user@"),
                token.replace("/token", "/authorize"),
            ] {
                assert!(
                    validate_token_endpoint(Some(issuer), &bad).is_err(),
                    "{bad}"
                );
            }
        }
        assert!(validate_token_endpoint(None, "https://acme.okta.com/oauth2/v1/token").is_err());
        assert!(aws_issuer("https://org.awsapps.com/start").is_ok());
        assert!(aws_issuer("https://org.awsapps.com.evil.test/start").is_err());
        assert_eq!(
            scope_string(Some(&json!(["openid", "offline_access", "openid"])))
                .unwrap()
                .as_deref(),
            Some("openid offline_access")
        );
    }
}
