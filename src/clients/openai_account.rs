//! Fixed-origin, GET-only OpenAI control plane. Never use a provider-supplied
//! endpoint, headers, forwarding client, proxy credentials or error messages.
use crate::domain::providers::openai_account::{organization_hint, Catalog};
use chrono::{Datelike, TimeZone, Utc};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use std::time::Duration;

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "invalid_response";
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_PAGES: usize = 20;

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with("sk-")
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

fn name(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains("sk-") && !s.chars().any(char::is_control))
        .map(|s| s.chars().take(120).collect())
}

fn id(value: &Value) -> Result<&str> {
    value["id"].as_str().filter(|s| valid_id(s)).ok_or(INVALID)
}

fn identity(item: &Value) -> Result<Value> {
    Ok(json!({"id":id(item)?,"name":name(&item["title"]).or_else(||name(&item["name"]))}))
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| "network")
}

async fn get(
    http: &Client,
    token: &str,
    path: &str,
    query: &[(&str, String)],
) -> Result<(Value, Option<String>)> {
    let mut response = http
        .get(format!("https://api.openai.com/v1/{path}"))
        .bearer_auth(token)
        .query(query)
        .send()
        .await
        .map_err(|_| "network")?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::UNAUTHORIZED => return Err("unauthorized"),
        StatusCode::FORBIDDEN => return Err("forbidden"),
        StatusCode::TOO_MANY_REQUESTS => return Err("too_many_requests"),
        StatusCode::NOT_FOUND => return Err("not_found"),
        _ => return Err("unavailable"),
    }
    let hint = organization_hint(response.headers());
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| "network")? {
        if bytes.len() > MAX_BYTES - data.len() {
            return Err(INVALID);
        }
        data.extend_from_slice(&bytes);
    }
    Ok((serde_json::from_slice(&data).map_err(|_| INVALID)?, hint))
}

pub(crate) async fn catalog(token: &str, model: String, at: i64) -> (Catalog, Option<String>) {
    let result = async {
        let (data, hint) = get(&client()?, token, "models", &[]).await?;
        let models = data["data"].as_array().ok_or(INVALID)?;
        if !models.iter().all(|m| m["id"].is_string()) {
            return Err(INVALID);
        }
        Ok((models.len(), models.iter().any(|m| m["id"] == model), hint))
    }
    .await;
    let (status, count, visible, hint) = match result {
        Ok((count, visible, hint)) => ("ok", Some(count), Some(visible), hint),
        Err(error) => (error, None, None, None),
    };
    (
        Catalog {
            at,
            status,
            count,
            model,
            visible,
        },
        hint,
    )
}

#[cfg(test)]
type Fixture = fn(&str, &[(&str, String)]) -> Result<Value>;

enum Listing<'a> {
    Projects,
    Keys(&'a str),
    Rates,
}

pub(crate) struct Admin<'a> {
    #[cfg(test)]
    fixture: Option<Fixture>,
    http: Client,
    token: &'a str,
}

impl<'a> Admin<'a> {
    pub(crate) fn new(token: &'a str) -> Result<Self> {
        if !token.starts_with("sk-admin-")
            || !(24..=256).contains(&token.len())
            || !token.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err("invalid_admin_key");
        }
        Ok(Self {
            http: client()?,
            #[cfg(test)]
            fixture: None,
            token,
        })
    }

    async fn read(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        #[cfg(test)]
        if let Some(read) = self.fixture {
            return read(path, query);
        }
        Ok(get(
            &self.http,
            self.token,
            &format!("organization{path}"),
            query,
        )
        .await?
        .0)
    }

    async fn list(&self, path: &str, kind: Listing<'_>) -> Result<Vec<Value>> {
        let mut query = vec![("limit", "100".into())];
        let mut items = Vec::new();
        for _ in 0..MAX_PAGES {
            let page = self.read(path, &query).await?;
            for item in page["data"].as_array().ok_or(INVALID)? {
                if items.len() >= 2000 {
                    return Err("page_limit");
                }
                match kind {
                    Listing::Keys(key) => {
                        if item["status"] != "inactive" && matches_key(item, key) {
                            items.push(json!({"id":id(item)?,"name":name(&item["name"]),"createdAt":item["created_at"].as_i64()}));
                        }
                    }
                    Listing::Projects => {
                        if item["status"] != "archived" {
                            items.push(identity(item)?);
                        }
                    }
                    Listing::Rates => items.push(json!({
                        "model":name(&item["model"]).ok_or(INVALID)?,
                        "requests":item["max_requests_per_1_minute"].as_u64(),
                        "tokens":item["max_tokens_per_1_minute"].as_u64(),
                        "images":item["max_images_per_1_minute"].as_u64()
                    })),
                }
            }
            if !page["has_more"].as_bool().ok_or(INVALID)? {
                return Ok(items);
            }
            let last = page["last_id"]
                .as_str()
                .filter(|s| valid_id(s))
                .ok_or(INVALID)?;
            query.truncate(1);
            query.push(("after", last.to_owned()));
        }
        Err("page_limit")
    }

    pub(crate) async fn discover(&self) -> Result<Value> {
        let org = identity(&self.read("", &[]).await?)?;
        let projects = self.list("/projects", Listing::Projects).await?;
        Ok(json!({"organization":org,"projects":projects}))
    }

    pub(crate) async fn keys(&self, project: &str, token: &str) -> Result<Vec<Value>> {
        if !valid_id(project) {
            return Err("invalid_id");
        }
        self.list(
            &format!("/projects/{project}/api_keys"),
            Listing::Keys(token),
        )
        .await
    }

    async fn details(&self, project: &str, key_id: &str, token: &str) -> Result<Value> {
        if !valid_id(project) || !valid_id(key_id) {
            return Err("invalid_id");
        }
        let item = self
            .read(
                &format!("/projects/{project}/api_keys/{key_id}"),
                &[("include_disabled", "true".into())],
            )
            .await?;
        if id(&item)? != key_id || !matches_key(&item, token) {
            return Err("key_mismatch");
        }
        Ok(item)
    }

    pub(crate) async fn verify(&self, project: &str, key_id: &str, token: &str) -> Result<()> {
        let key = self.details(project, key_id, token).await?;
        if key["status"] != "active"
            || key["owner_project_access"] == "inactive"
            || key["expires_at"]
                .as_i64()
                .is_some_and(|expiry| expiry <= Utc::now().timestamp())
        {
            return Err("key_inactive");
        }
        Ok(())
    }
}

// Require an explicit project + key choice and a matching *masked* value
// from the detail endpoint. Never send the inference secret to Admin APIs.
fn matches_key(item: &Value, token: &str) -> bool {
    let Some(mask) = item["redacted_value"].as_str() else {
        return false;
    };
    let Some((prefix, suffix)) = mask.split_once("...").or_else(|| mask.split_once('…')) else {
        return false;
    };
    prefix.starts_with("sk-")
        && prefix.len() > 3
        && suffix.len() >= 3
        && token.len() > prefix.len() + suffix.len()
        && token.starts_with(prefix)
        && token.ends_with(suffix)
}

#[derive(Clone, Copy)]
pub(crate) struct Window {
    pub month: i64,
    pub today: i64,
    pub end: i64,
}
impl Window {
    pub(crate) fn now() -> Self {
        let now = Utc::now();
        let start = |day| {
            Utc.with_ymd_and_hms(now.year(), now.month(), day, 0, 0, 0)
                .single()
                .expect("valid UTC day")
                .timestamp()
        };
        Self {
            month: start(1),
            today: start(now.day()),
            end: now.timestamp().max(start(now.day()) + 1),
        }
    }
}

#[derive(Clone, Copy)]
enum Report {
    Costs,
    Completions,
    Images,
    Searches,
}
impl Report {
    fn path(self) -> &'static str {
        match self {
            Self::Costs => "/costs",
            Self::Completions => "/usage/completions",
            Self::Images => "/usage/images",
            Self::Searches => "/usage/web_search_calls",
        }
    }
    fn add(self, total: &mut Totals, row: &Value) -> Result<()> {
        let number = |k: &str| row[k].as_u64().ok_or(INVALID);
        match self {
            Self::Costs => {
                let amount = &row["amount"];
                if !amount["currency"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case("usd"))
                {
                    return Err(INVALID);
                }
                total.usd += amount["value"].as_f64().ok_or(INVALID)?;
                if !total.usd.is_finite() {
                    return Err(INVALID);
                }
            }
            Self::Completions => {
                total.count = total
                    .count
                    .checked_add(number("num_model_requests")?)
                    .ok_or(INVALID)?;
                total.tokens = total
                    .tokens
                    .checked_add(number("input_tokens")?)
                    .and_then(|s| s.checked_add(row["output_tokens"].as_u64()?))
                    .ok_or(INVALID)?;
            }
            Self::Images => {
                total.count = total.count.checked_add(number("images")?).ok_or(INVALID)?
            }
            Self::Searches => {
                total.count = total
                    .count
                    .checked_add(number("num_requests")?)
                    .ok_or(INVALID)?
            }
        }
        Ok(())
    }
}

#[derive(Default, serde::Serialize)]
struct Totals {
    usd: f64,
    tokens: u64,
    count: u64,
}
#[derive(Default, serde::Serialize)]
struct Summary {
    today: Totals,
    month: Totals,
}

fn add_page(
    total: &mut Summary,
    page: &Value,
    report: Report,
    window: Window,
    group: Option<(&str, &str)>,
) -> Result<()> {
    for bucket in page["data"].as_array().ok_or(INVALID)? {
        let start = bucket["start_time"].as_i64().ok_or(INVALID)?;
        if start < window.month || start >= window.end || start % 86400 != 0 {
            return Err(INVALID);
        }
        for row in bucket["results"].as_array().ok_or(INVALID)? {
            if let Some((field, id)) = group {
                // A missing or mismatched grouping must never count as this key's spend.
                if row[field].as_str() != Some(id) {
                    return Err("scope_mismatch");
                }
            }
            report.add(&mut total.month, row)?;
            if start >= window.today {
                report.add(&mut total.today, row)?;
            }
        }
    }
    Ok(())
}

fn section(result: Result<Summary>) -> Value {
    match result {
        Ok(v) => json!(v),
        Err(error) => json!({"error":error}),
    }
}

fn budget(limit: Result<&Value>, costs: Result<Summary>) -> Value {
    let mut view = section(costs);
    if let Ok(value) = limit {
        if value.is_null() {
            view["limitStatus"] = json!("none");
            return view;
        }
        if value["interval"] == "month"
            && value["currency"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("usd"))
        {
            if let Some(cents) = value["threshold_amount"].as_u64() {
                let limit = cents as f64 / 100.;
                view["limitUsd"] = json!(limit);
                if let Some(spent) = view.pointer("/month/usd").and_then(Value::as_f64) {
                    view["remainingUsd"] = json!((limit - spent).max(0.0));
                }
                view["limitStatus"] =
                    match value.pointer("/enforcement/status").and_then(Value::as_str) {
                        Some("enforcing") => json!("enforcing"),
                        Some("inactive") => json!("inactive"),
                        _ => json!("unknown"),
                    };
                return view;
            }
        }
    }
    view["limitStatus"] = json!("unknown");
    view
}
impl Admin<'_> {
    async fn report(
        &self,
        window: Window,
        report: Report,
        group: Option<(&str, &str)>,
    ) -> Result<Summary> {
        let mut query = vec![
            ("start_time", window.month.to_string()),
            ("end_time", window.end.to_string()),
            ("limit", "31".into()),
            ("bucket_width", "1d".into()),
        ];
        if let Some((field, id)) = group {
            query.push((
                if field == "api_key_id" {
                    "api_key_ids"
                } else {
                    "project_ids"
                },
                id.to_owned(),
            ));
            query.push(("group_by", field.to_owned()));
        }
        let size = query.len();
        let mut total = Summary::default();
        let mut cursors = std::collections::BTreeSet::new();
        for _ in 0..MAX_PAGES {
            let page = self.read(report.path(), &query).await?;
            add_page(&mut total, &page, report, window, group)?;
            if !page["has_more"].as_bool().ok_or(INVALID)? {
                return Ok(total);
            }
            let cursor = page["next_page"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or(INVALID)?;
            if !cursors.insert(cursor.to_owned()) {
                return Err(INVALID);
            }
            query.truncate(size);
            query.push(("page", cursor.to_owned()));
        }
        Err("page_limit")
    }

    pub(crate) async fn sync(
        &self,
        org: &str,
        project: &str,
        key_id: &str,
        token: &str,
    ) -> Result<Value> {
        let item = self.details(project, key_id, token).await?;
        let path = format!("/projects/{project}");
        let (org_result, project_result) =
            tokio::try_join!(self.read("", &[]), self.read(&path, &[]))?;
        if id(&org_result)? != org || id(&project_result)? != project {
            return Err("scope_mismatch");
        }
        let owner = &item["owner"];
        let owner_type = match owner["type"].as_str() {
            Some("user") => "user",
            Some("service_account") => "service_account",
            _ => "unknown",
        };
        let window = Window::now();
        let key_group = Some(("api_key_id", key_id));
        let project_limit_path = format!("{path}/spend_limit");
        let (key_cost, project_cost, org_cost) = tokio::join!(
            self.report(window, Report::Costs, key_group),
            self.report(window, Report::Costs, Some(("project_id", project))),
            self.report(window, Report::Costs, None)
        );
        let rates_path = format!("{path}/rate_limits");
        let (project_limit, org_limit, rates) = tokio::join!(
            self.read(&project_limit_path, &[]),
            self.read("/spend_limit", &[]),
            self.list(&rates_path, Listing::Rates)
        );
        let (completions, images, searches) = tokio::join!(
            self.report(window, Report::Completions, key_group),
            self.report(window, Report::Images, key_group),
            self.report(window, Report::Searches, key_group)
        );
        let access = |k: &str| match item[k].as_str() {
            Some("active") => "active",
            Some("inactive") => "inactive",
            _ => "unknown",
        };
        Ok(json!({
            "asOf":window.end*1000,
            "projectRates":rates.ok(),
            "organization":identity(&org_result)?, "project":identity(&project_result)?,
            "key":{"id":key_id,"name":name(&item["name"]),"status":access("status"),"ownerAccess":access("owner_project_access"),
                "ownerType":owner_type,"owner":name(&owner[owner_type]["name"]),
                "createdAt":item["created_at"].as_i64(),"expiresAt":item["expires_at"].as_i64(),"lastUsedAt":item["last_used_at"].as_i64()},
            "costs":{
                "key":budget(Ok(&item["spend_limit"]),key_cost),
                "project":budget(project_limit.as_ref().map_err(|e|*e),project_cost),
                "organization":budget(org_limit.as_ref().map_err(|e|*e),org_cost)
            },
            "usage":{"completions":section(completions),"images":section(images),"searches":section(searches)}
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(path: &str, query: &[(&str, String)]) -> Result<Value> {
        let param = |field: &str| {
            query
                .iter()
                .find(|(key, _)| *key == field)
                .map(|(_, v)| v.as_str())
        };
        let key = json!({"id":"key_1","name":"my-key","status":"active","redacted_value":"sk-fix...123","owner":{"type":"user","user":{"name":"Test","email":"hidden@example.org"}},
            "spend_limit":{"threshold_amount":500,"interval":"month","currency":"USD","enforcement":{"status":"enforcing"}}});
        let project = json!({"id":"proj_1","name":"project"});
        let page = |data: Value| json!({"data":data,"has_more":false});
        match path {
            "" => Ok(json!({"id":"org_1","name":"test"})),
            "/projects" if param("after").is_none() => {
                Ok(json!({"data":[],"has_more":true,"last_id":"proj_0"}))
            }
            "/projects" => {
                assert_eq!(param("after"), Some("proj_0"));
                Ok(page(json!([project])))
            }
            "/projects/proj_1" => Ok(project),
            "/projects/proj_1/api_keys" => Ok(page(
                json!([key,{"id":"wrong","redacted_value":"sk-abc...123"}]),
            )),
            "/projects/proj_1/api_keys/key_1" => {
                assert_eq!(param("include_disabled"), Some("true"));
                Ok(key)
            }
            "/projects/proj_1/spend_limit" => Err("forbidden"),
            "/projects/proj_1/rate_limits" => Ok(page(
                json!([{"model":"fixture","max_tokens_per_1_minute":1000}]),
            )),
            "/spend_limit" => Ok(Value::Null),
            "/costs" | "/usage/completions" | "/usage/images" | "/usage/web_search_calls" => {
                let group = param("group_by");
                let id = match group {
                    Some("api_key_id") => {
                        assert_eq!(param("api_key_ids"), Some("key_1"));
                        "key_1"
                    }
                    Some("project_id") => {
                        assert_eq!(param("project_ids"), Some("proj_1"));
                        "proj_1"
                    }
                    None => {
                        assert_eq!(path, "/costs");
                        "org_1"
                    }
                    _ => panic!("unexpected scope"),
                };
                assert_eq!(param("bucket_width"), Some("1d"));
                let start = param("start_time").unwrap().parse::<i64>().unwrap();
                if path == "/usage/images" {
                    return Err("forbidden");
                }
                if path == "/costs" && param("page").is_none() {
                    return Ok(json!({"data":[],"has_more":true,"next_page":"cursor"}));
                }
                if path == "/costs" {
                    assert_eq!(param("page"), Some("cursor"));
                }
                let mut row = json!({"amount":{"currency":"usd","value":if id=="key_1"{4}else{99}},"input_tokens":5,"output_tokens":2,"num_model_requests":1,"num_requests":2});
                if let Some(field) = group {
                    row[field] = json!(id);
                }
                Ok(page(json!([{"start_time":start,"results":[row]}])))
            }
            _ => panic!("unrecognized endpoint {path}"),
        }
    }
    #[tokio::test]
    async fn scoped_admin_sync_paginates_and_keeps_partial_failures_separate() {
        let mut admin = Admin::new("sk-admin-local-fixture-only").unwrap();
        admin.fixture = Some(fixture);
        let secret = "sk-fixExample123";
        let discovery = admin.discover().await.unwrap();
        assert_eq!(discovery["projects"][0]["id"], "proj_1");
        assert_eq!(admin.keys("proj_1", secret).await.unwrap().len(), 1);
        assert!(admin
            .verify("proj_1", "key_1", "sk-otherExample123")
            .await
            .is_err());
        admin.verify("proj_1", "key_1", secret).await.unwrap();
        let view = admin
            .sync("org_1", "proj_1", "key_1", secret)
            .await
            .unwrap();
        assert_eq!(view["costs"]["key"]["remainingUsd"], 1.);
        assert_eq!(view["costs"]["key"]["limitStatus"], "enforcing");
        assert_eq!(view["costs"]["project"]["month"]["usd"], 99.);
        assert_eq!(view["costs"]["project"]["limitStatus"], "unknown");
        assert_eq!(view["usage"]["images"]["error"], "forbidden");
        assert_eq!(view["usage"]["completions"]["month"]["tokens"], 7);
        assert_eq!(view["usage"]["searches"]["month"]["count"], 2);
        assert_eq!(view["projectRates"][0]["tokens"], 1000);
        for forbidden in ["sk-", "hidden@example.org", "redacted_value"] {
            assert!(!view.to_string().contains(forbidden));
        }
    }

    #[test]
    fn key_choice_requires_both_ends_and_safe_path() {
        let item = json!({"redacted_value":"sk-abc...xyz"});
        assert!(matches_key(&item, "sk-abc1234xyz"));
        assert!(!matches_key(&item, "sk-other1234xyz"));
        assert!(!matches_key(
            &json!({"redacted_value":"...xyz"}),
            "sk-abc1234xyz"
        ));
        for bad in ["", "/other", "a%2fb", "..", "org?q", "sk-secret"] {
            assert!(!valid_id(bad));
        }
    }
    #[test]
    fn cost_scope_currency_and_limits_are_independent() {
        let window = Window {
            month: 0,
            today: 86400,
            end: 86402,
        };
        let mut s = Summary::default();
        let page = |time, value| json!({"data":[{"start_time":time,"results":[{"api_key_id":"key_a","amount":{"currency":"usd","value":value}}]}]});
        let group = Some(("api_key_id", "key_a"));
        add_page(&mut s, &page(0, 2.25), Report::Costs, window, group).unwrap();
        add_page(&mut s, &page(86400, 3.0), Report::Costs, window, group).unwrap();
        let limit = json!({"currency":"USD","interval":"month","threshold_amount":1000,"enforcement":{"status":"inactive"}});
        let v = budget(Ok(&limit), Ok(s));
        assert_eq!(v["remainingUsd"], 4.75);
        assert_eq!(v["limitStatus"], "inactive");
        assert_eq!(v["today"]["usd"], 3.0);
        assert!(budget(Ok(&limit), Err("forbidden"))
            .get("remainingUsd")
            .is_none());
        let mut s = Summary::default();
        assert!(add_page(
            &mut s,
            &page(0, 5.),
            Report::Costs,
            window,
            Some(("api_key_id", "key_b"))
        )
        .is_err());
        let mut eur = page(0, 1.);
        eur["data"][0]["results"][0]["amount"]["currency"] = json!("eur");
        assert!(add_page(&mut s, &eur, Report::Costs, window, group).is_err());
    }
}
