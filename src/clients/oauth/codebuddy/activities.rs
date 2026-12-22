//! Fixed-origin WorkBuddy CN operations. Never synthesize client activity.
use super::*;
use crate::domain::accounts::{checkin, workbuddy_rewards::*};
use std::collections::BTreeSet;

const BUDDY_INFO_PATH: &str = "/activity/growth/buddy/info";
const BUDDY_LIST_PATH: &str = "/activity/growth/buddy/list";
const BUDDY_AGREEMENT_PATH: &str = "/activity/growth/buddy/agreement";
const BUDDY_VISIBLE_PATH: &str = "/activity/growth/buddy/visible";
const LEGACY_VISIBLE_PATH: &str = "/v2/activity/growth/buddy/visible";
const BUDDY_FIRST_PATH: &str = "/activity/growth/buddy/first";
const TASKS_PATH: &str = "/v2/activity/growth/tasks";
const GROWTH_ORIGIN: &str = "https://copilot.tencent.com";
const WEB_ORIGIN: &str = "https://www.workbuddy.cn";
const PORTAL_ORIGIN: &str = "https://www.codebuddy.cn";

#[derive(Clone, Copy, Debug)]
pub(crate) struct Failure {
    pub reason: &'static str,
    pub uncertain: bool,
    pub delay: i64,
}
fn fail(reason: &'static str) -> Failure {
    Failure {
        reason,
        uncertain: true,
        delay: 0,
    }
}
fn number(v: &Value) -> Option<u32> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .and_then(|n| n.try_into().ok())
}
fn amount(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n >= 0.)
}
fn code(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| valid_code(s))
        .map(String::from)
        .or_else(|| v.as_u64().map(|n| n.to_string()))
}
fn label(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(90)
        .collect()
}
// A presented charge, unknown fee, unavailable period or verification step
// makes a resource ineligible. Never follow redirect or purchase URLs.
fn eligible(v: &Value) -> bool {
    [
        "requires_payment",
        "is_paid",
        "paid_draw",
        "paid",
        "requires_captcha",
        "require_verify",
        "requires_consent",
        "expired",
        "disabled",
    ]
    .iter()
    .all(|k| v.get(k).is_none_or(|x| x == false))
        && ["in_period", "enabled", "is_free"]
            .iter()
            .all(|k| v.get(k).is_none_or(|x| x == true))
        && [
            "cost",
            "fee",
            "price",
            "credit_cost",
            "energy_cost",
            "cost_per_draw",
        ]
        .iter()
        .all(|k| v.get(k).is_none_or(|x| amount(x) == Some(0.)))
}
// A proxy can return HTTP 404 with an application-level 403 or 429.
// Only a plain route miss may leave the other source authoritative.
fn missing_buddy_route(body: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return std::str::from_utf8(body).is_ok_and(|s| {
            matches!(
                s.trim(),
                "" | "Not Found" | "404 page not found" | "Method Not Allowed"
            )
        });
    };
    value.as_object().is_some_and(|obj| {
        obj.keys()
            .all(|k| matches!(k.as_str(), "code" | "message" | "msg" | "data"))
            && value
                .get("code")
                .is_none_or(|n| matches!(number(n), Some(404 | 405)))
            && value["data"].is_null()
            && ["message", "msg"].iter().all(|key| {
                value.get(key).is_none_or(|v| {
                    v.as_str().is_some_and(|s| {
                        matches!(
                            s.trim().to_ascii_lowercase().as_str(),
                            "not found" | "404 page not found" | "method not allowed"
                        )
                    })
                })
            })
    })
}

fn data(status: StatusCode, body: &[u8]) -> Result<Value, Failure> {
    if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
        return Err(fail("unavailable"));
    }
    let parsed = serde_json::from_slice::<Value>(body);
    let business = parsed.as_ref().ok().and_then(buddy_business_code);
    let restriction = match business.map(buddy_business_status) {
        Some(StatusCode::FORBIDDEN) => 403,
        Some(StatusCode::TOO_MANY_REQUESTS) => 429,
        Some(StatusCode::UNAUTHORIZED)
            if status != StatusCode::FORBIDDEN && status != StatusCode::TOO_MANY_REQUESTS =>
        {
            401
        }
        _ => status.as_u16(),
    };
    if matches!(restriction, 401 | 403 | 429) {
        return Err(Failure {
            reason: match restriction {
                401 => "auth",
                403 => "restricted",
                _ => "rate_limited",
            },
            uncertain: false,
            delay: if restriction == 429 { 900_000 } else { 0 },
        });
    }
    let mut value = parsed.map_err(|_| fail("invalid_response"))?;
    let n = number(&value["code"]).ok_or_else(|| fail("invalid_response"))?;
    if !status.is_success() || n != 0 {
        let reason = match (status.as_u16(), n) {
            (401, _) | (_, 401) => "auth",
            (403, _) | (_, 403 | 11140) => "restricted",
            (429, _) | (_, 429) => "rate_limited",
            _ => "rejected",
        };
        return Err(Failure {
            reason,
            uncertain: (500..600).contains(&n) || !status.is_success() && n == 0,
            delay: if reason == "rate_limited" { 900000 } else { 0 },
        });
    }
    if !value["data"].is_object()
        || ["/success", "/data/success"]
            .iter()
            .any(|path| value.pointer(path).is_some_and(|v| v != true))
    {
        return Err(fail("invalid_response"));
    }
    Ok(value["data"].take())
}

#[derive(Default)]
pub(crate) struct ReadSet {
    pub adoption: bool,
    pub compare_web: bool,
    pub tasks: bool,
    pub travel: bool,
    pub streak: bool,
    pub draw: bool,
    pub event: bool,
}
impl ReadSet {
    pub fn include(&mut self, a: Action, target: &str) {
        match a {
            Action::Adopt => self.adoption = true,
            Action::Accept if target == FIRST_BUDDY_TASK => self.adoption = true,
            Action::Accept | Action::Claim => self.tasks = true,
            Action::Collect | Action::Depart => self.travel = true,
            Action::Redeem | Action::Makeup => self.streak = true,
            Action::Draw => self.draw = true,
            Action::EventClaim | Action::EventDraw => self.event = true,
        }
    }
}

pub(crate) struct Client<'a> {
    http: reqwest::Client,
    account: &'a Account,
}
impl<'a> Client<'a> {
    pub fn new(account: &'a Account) -> Result<Self, Failure> {
        if checkin::unsupported_reason(account).is_some() || checkin::international(account) {
            return Err(fail("unsupported"));
        }
        let http = crate::infra::http::outbound_client_builder()
            .map_err(|_| fail("unavailable"))?
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .map_err(|_| fail("unavailable"))?;
        Ok(Self { http, account })
    }
    async fn request(&self, path: &str, body: Option<Value>) -> Result<Value, Failure> {
        let site = if path.starts_with("/portal/") {
            PORTAL_ORIGIN
        } else {
            GROWTH_ORIGIN
        };
        self.request_at(site, path, body).await
    }

    async fn request_at(
        &self,
        site: &'static str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, Failure> {
        let a = self.account;
        let profile = CodeBuddyAccountProfile::parse_for(a.provider_type, a.profile.as_ref())
            .map_err(|_| fail("unsupported"))?;
        let identity = buddy_product_policy(a.provider_type, profile.site)
            .map_err(|_| fail("unsupported"))?
            .client_identity;
        let token = profile_access_token(a).map_err(|_| fail("auth"))?;
        // Web is a read-only comparison of the task list on explicit sync.
        if site == WEB_ORIGIN && (path != TASKS_PATH || body.is_some()) {
            return Err(fail("unsupported"));
        }
        let browser_origin = if site == WEB_ORIGIN {
            WEB_ORIGIN
        } else {
            PORTAL_ORIGIN
        };
        let write = body.is_some();
        #[cfg(not(test))]
        let origin = site;
        #[cfg(test)]
        let origin = a
            .raw
            .as_ref()
            .and_then(|v| v["testActivityOrigin"].as_str())
            .filter(|s| s.starts_with("http://127.0.0.1:") && s[17..].parse::<u16>().is_ok())
            .unwrap_or(site);
        let url = format!("{origin}{path}");
        let req = match body {
            None => self.http.get(url),
            Some(v) => self.http.post(url).json(&v),
        };
        let mut res =
            authenticated_request(identity, req, token, &profile.uid, None, &profile.domain)
                .header("Origin", browser_origin)
                .header("Referer", format!("{browser_origin}/"))
                .timeout(Duration::from_secs(8))
                .send()
                .await
                .map_err(|_| fail("unavailable"))?;
        let status = res.status();
        let delay = super::checkin::retry_after(
            res.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
            crate::infra::time::now_ms() as i64,
        );
        let bytes =
            crate::infra::http::read_response_body_limited(&mut res, MAX_RESPONSE_BODY_BYTES)
                .await
                .map_err(|_| fail("invalid_response"))?;
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) && !write
            && matches!(
                path,
                BUDDY_INFO_PATH
                    | BUDDY_LIST_PATH
                    | BUDDY_AGREEMENT_PATH
                    | BUDDY_VISIBLE_PATH
                    | LEGACY_VISIBLE_PATH
            )
            && delay.is_none()
            && missing_buddy_route(&bytes)
        {
            return Err(fail("status_unavailable"));
        }
        data(status, &bytes).map_err(|mut e| {
            if write && path == BUDDY_FIRST_PATH && e.reason == "rejected" && !e.uncertain {
                e.reason = adoption_rejection(&bytes);
            }
            e.delay = e.delay.max(delay.unwrap_or_default());
            e
        })
    }
    pub async fn read(&self, now: i64, read: &ReadSet) -> Result<Snapshot, Failure> {
        let mut snap = Snapshot {
            at: now,
            ..Default::default()
        };
        let mut pages = vec![
            ("tasks", TASKS_PATH),
            ("energy", "/v2/activity/growth/energy"),
            ("streak", "/activity/growth/streak"),
            ("calendar", "/activity/growth/heatmap"),
            ("buddy", BUDDY_INFO_PATH),
            ("travel", "/activity/growth/buddy/travel/status"),
            ("locations", "/activity/growth/buddy/travel/config"),
            ("draw", "/activity/growth/lottery/summary"),
        ];
        pages.retain(|(name, _)| match *name {
            "tasks" => read.tasks || read.adoption,
            "energy" => read.tasks,
            "streak" | "calendar" => read.streak,
            "draw" => read.draw,
            "buddy" => read.adoption || read.tasks || read.travel,
            _ => read.travel,
        });
        if read.event {
            pages.extend([
                ("event", "/portal/activity/school/config"),
                ("eventTasks", "/portal/activity/school/tasks"),
            ]);
        }
        for (name, path) in pages {
            // Travel may be unavailable before adoption. A full manual sync can
            // still fetch destinations so the first trip can be configured.
            if (snap.buddy != Some(true) || snap.inactive_buddy)
                && (name == "travel" || name == "locations" && read.adoption)
            {
                continue;
            }
            let result = if name == "buddy"
                && (read.adoption || read.travel || snap.first_task().is_some())
            {
                self.read_buddy(&mut snap, path).await
            } else {
                self.request(path, None)
                    .await
                    .map(|v| project(&mut snap, name, &v))
            };
            match result {
                Ok(true) => {}
                Err(e)
                    if matches!(e.reason, "restricted" | "auth" | "rate_limited")
                        || e.delay > 0 =>
                {
                    return Err(e)
                }
                Ok(false) | Err(_) => snap.missing.push(name.into()),
            }
        }
        if snap
            .missing
            .iter()
            .any(|m| m == "eventTasks" || m == "event")
        {
            snap.event = None;
            snap.event_chances = None;
        }
        if read.compare_web
            && snap.buddy != Some(true)
            && snap.first_task().is_some_and(|t| {
                matches!(
                    t.state.as_str(),
                    "not_accepted" | "accepted" | "in_progress"
                )
            })
        {
            let web = self.request_at(WEB_ORIGIN, TASKS_PATH, None).await;
            snap.web_task_state = Some(match web {
                Ok(v) => tasks(&v, false)
                    .and_then(|tasks| tasks.into_iter().find(|t| t.code == "first_buddy"))
                    .map(|task| task.state)
                    .unwrap_or_else(|| "unknown".into()),
                Err(e) if e.delay > 0 || matches!(e.reason, "rate_limited" | "restricted") => {
                    return Err(e)
                }
                Err(_) => "unavailable".into(),
            });
        }
        Ok(snap)
    }

    async fn optional_buddy(&self, path: &str) -> Result<Option<Value>, Failure> {
        match self.request(path, None).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.reason == "status_unavailable" => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn read_buddy(&self, snap: &mut Snapshot, path: &str) -> Result<bool, Failure> {
        let info = self.optional_buddy(path).await?;
        if info.as_ref().is_some_and(|v| v["buddy"].is_object()) {
            return Ok(project_buddy(snap, info.as_ref(), None));
        }
        // An empty active slot may still have owned instances. Never infer
        // eligibility from the desktop display switch or a trip ID.
        let list = self.optional_buddy(BUDDY_LIST_PATH).await?;
        let visible = if list.is_none() {
            match self.optional_buddy(BUDDY_VISIBLE_PATH).await? {
                Some(v) => Some(v),
                None => self.optional_buddy(LEGACY_VISIBLE_PATH).await?,
            }
        } else {
            None
        };
        if !project_ownership(snap, info.as_ref(), list.as_ref(), visible.as_ref()) {
            return Ok(false);
        }
        if snap.buddy == Some(false)
            && snap.first_task().is_some_and(|t| t.state == "completed")
            && snap.can_adopt != Some(false)
        {
            // Clear any legacy flag before the network await. A failed read
            // must not leave an actionable fallback in a partial snapshot.
            let prior = snap.agreement_accepted.take();
            match self.optional_buddy(BUDDY_AGREEMENT_PATH).await? {
                Some(v) => {
                    let Some(agreed) = v["agreed"].as_bool() else {
                        return Ok(false);
                    };
                    if prior.is_some_and(|old| old != agreed)
                        || !eligible(&v)
                        || v.get("can_adopt").is_some_and(|x| x != true)
                    {
                        return Ok(false);
                    }
                    snap.agreement_checked = true;
                    snap.agreement_accepted = Some(agreed);
                }
                None => snap.agreement_accepted = prior,
            }
        }
        Ok(true)
    }

    pub async fn confirm_agreement(&self, op: &Operation) -> Result<(), Failure> {
        if op.automatic
            || op.action != Action::Adopt
            || op.target != "first_buddy"
            || op.reason != "agreement_pending"
            || op.agreement_version.as_deref() != Some(FIRST_BUDDY_TERMS)
        {
            return Err(fail("invalid_target"));
        }
        let receipt = self
            .request(BUDDY_AGREEMENT_PATH, Some(json!({"agree":true})))
            .await?;
        if receipt.get("agreed").is_some_and(|v| v != true) || !eligible(&receipt) {
            return Err(fail("agreement_unverified"));
        }
        Ok(())
    }

    pub async fn submit(&self, op: &Operation) -> Result<Award, Failure> {
        use Action::*;
        let t = &op.target;
        if !valid_code(t) {
            return Err(fail("invalid_target"));
        }
        let (path, body) = match op.action {
            Adopt if t == "first_buddy" && op.reason != "agreement_pending" => {
                (BUDDY_FIRST_PATH.into(), json!({}))
            }
            Adopt => return Err(fail("invalid_target")),
            Claim if t == FIRST_BUDDY_TASK => return Err(fail("invalid_target")),
            Accept => (
                "/v2/activity/growth/tasks/accept".into(),
                json!({"task_codes":[t]}),
            ),
            Claim => (format!("/activity/growth/tasks/{t}/claim"), json!({})),
            Depart => (
                "/activity/growth/buddy/travel/depart".into(),
                json!({"location_id":t.parse::<u32>().map_err(|_|fail("invalid_target"))?}),
            ),
            Collect => (
                "/activity/growth/buddy/travel/claim".into(),
                json!({"record_id":t.parse::<u64>().map_err(|_|fail("invalid_target"))?}),
            ),
            Makeup => (
                "/activity/growth/makeup-cards/use".into(),
                json!({"target_date":t}),
            ),
            Redeem => (
                "/activity/growth/redeem".into(),
                json!({"tier":t,"client_token":op.id}),
            ),
            Draw => (
                "/activity/growth/lottery/draw".into(),
                json!({"client_token":op.id}),
            ),
            EventClaim => (
                format!("/portal/activity/school/tasks/{t}/claim"),
                json!({}),
            ),
            EventDraw => (
                "/portal/activity/school/wheel/draw".into(),
                json!({"draw_uuid":op.id}),
            ),
        };
        let v = self.request(&path, Some(body)).await?;
        parse_receipt(op, &v)
    }
}

// Only stable reason codes may escape the client. Never store upstream messages.
fn adoption_rejection(body: &[u8]) -> &'static str {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return "rejected";
    };
    let message = v["msg"]
        .as_str()
        .or_else(|| v["message"].as_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if message.contains("task not completed") || message.contains("任务未完成") {
        "adoption_task_incomplete"
    } else if message.contains("agreement") || message.contains("协议") {
        "adoption_agreement_required"
    } else if message.contains("already claimed")
        || message.contains("already adopted")
        || message.contains("已领取")
    {
        "adoption_already_claimed"
    } else {
        "rejected"
    }
}

fn parse_receipt(op: &Operation, v: &Value) -> Result<Award, Failure> {
    use Action::*;
    let t = &op.target;
    if op.action == Accept {
        let items = v["results"]
            .as_array()
            .ok_or_else(|| fail("missing_result"))?;
        if items.len() != 1 || items[0]["task_code"] != t.as_str() {
            return Err(fail("missing_result"));
        }
        let status = items[0]["status"].as_str();
        if t == FIRST_BUDDY_TASK && status == Some("error") {
            return Err(Failure {
                reason: "rejected",
                uncertain: false,
                delay: 0,
            });
        }
        if !matches!(status, Some("accepted" | "already_accepted")) {
            return Err(fail("missing_result"));
        }
    }
    if v.get("already_claimed").is_some_and(|x| x != false)
        || v.get("success").is_some_and(|x| x != true)
        || v["requires_captcha"] == true
        || v["requires_payment"] == true
        || v.get("task_code")
            .is_some_and(|n| code(n).as_ref() != Some(t))
        || v.get("tier").is_some_and(|n| code(n).as_ref() != Some(t))
        || v.get("target_date")
            .is_some_and(|n| code(n).as_ref() != Some(t))
        || (op.action == Collect
            && v.get("record_id")
                .is_some_and(|n| code(n).as_ref() != Some(t)))
        || ["client_token", "draw_uuid"]
            .iter()
            .any(|k| v.get(k).is_some_and(|n| n != op.id.as_str()))
    {
        return Err(fail("verify_result"));
    }
    let mut credit = None;
    for value in ["credit", "credit_amount", "reward_credit"]
        .iter()
        .filter_map(|k| v.get(k))
    {
        let n = amount(value).ok_or_else(|| fail("verify_result"))?;
        if credit.is_some_and(|old| old != n) {
            return Err(fail("verify_result"));
        }
        credit = Some(n);
    }
    let award = Award {
        credit,
        energy: number(&v["energy"]),
        cards: number(&v["cards"]),
        chances: (!op.action.draw()).then(|| number(&v["chances"])).flatten(),
        prize: code(&v["prize_code"]).map(|s| match s.as_str() {
            "school_credit_6"
            | "school_credit_66"
            | "school_voucher_luckin"
            | "kfc_ok"
            | "kfc_ice"
            | "kugou"
            | "credits"
            | "energy"
            | "makeup_card"
            | "voucher" => s,
            _ => "unknown".into(),
        }),
        balance: number(&v["chance_balance"]).or_else(|| number(&v["chances"])),
    };
    let evidence = match op.action {
        Accept => true,
        Adopt => {
            v["buddy"].as_object().is_some_and(|b| !b.is_empty())
                || (v["success"] == true && award.credit.is_some())
        }
        Depart => number(&v["record_id"]).is_some_and(|n| n > 0) || v["state"] == "traveling",
        Makeup => v["target_date"] == t.as_str() && (v["success"] == true || v["used"] == true),
        Draw | EventDraw => award.prize.is_some() || award.credit.is_some(),
        _ => {
            award.credit.is_some()
                || award.energy.is_some()
                || award.cards.is_some()
                || award.chances.is_some()
                || v["success"] == true
        }
    };
    if !evidence {
        return Err(fail("missing_result"));
    }
    Ok(award)
}

fn tasks(v: &Value, school: bool) -> Option<Vec<Task>> {
    let items = v["tasks"].as_array()?;
    if items.len() > 200 {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for t in items {
        let key = code(&t["task_code"]).or_else(|| code(&t["code"]))?;
        if !seen.insert(key.clone()) {
            return None;
        }
        let state = t[if school { "status" } else { "accept_status" }]
            .as_str()
            .unwrap_or("unknown");
        let prog = &t["progress"];
        let cycle = code(&t["instance_id"]).or_else(|| code(&t["cycle_id"]));
        let prerequisites = match t.get("prerequisites") {
            None => vec![],
            Some(v) => v
                .as_array()?
                .iter()
                .take(32)
                .map(code)
                .collect::<Option<Vec<_>>>()?,
        };
        let locked = !eligible(v)
            || !eligible(t)
            || t.get("prerequisite_met").is_some_and(|x| x != true)
            || t["prerequisites"]
                .as_array()
                .is_some_and(|a| a.len() > 32 || school && !a.is_empty())
            || (matches!(
                t["task_type"].as_str(),
                Some("daily" | "repeat" | "weekly" | "limited")
            ) && cycle.is_none())
            || t.get("locked").is_some_and(|v| v.as_bool() != Some(false))
            || key != "first_buddy"
                && matches!(t["task_type"].as_str(), Some("auto" | "beginner"))
                && state == "not_accepted"
            || key == "first_buddy"
                && (t.get("has_reward").is_some_and(|v| v != true)
                    || t.get("reward_buddy").is_some_and(|v| v != true));
        out.push(Task {
            reviewed: reviewed_task(&key, school),
            prerequisites,
            code: key,
            title: label(&t["title"]),
            task_type: code(&t["task_type"]).unwrap_or_default(),
            description: label(if t["task_desc"].is_string() {
                &t["task_desc"]
            } else {
                &t["description"]
            }),
            reward_energy: number(&t["reward_energy"]),
            reward_buddy: t["reward_buddy"].as_bool(),
            state: if matches!(
                state,
                "claimed" | "completed" | "not_accepted" | "accepted" | "in_progress"
            ) {
                state.into()
            } else {
                "unknown".into()
            },
            current: number(&prog["current"]).or_else(|| number(prog)),
            target: number(&prog["target"]).or_else(|| number(&t["target_count"])),
            locked,
            cycle,
            credit: amount(&t["reward_credit"]),
        });
    }
    Some(out)
}

fn project_buddy(s: &mut Snapshot, info: Option<&Value>, visible: Option<&Value>) -> bool {
    project_ownership(s, info, None, visible)
}

fn project_ownership(
    s: &mut Snapshot,
    info: Option<&Value>,
    list: Option<&Value>,
    visible: Option<&Value>,
) -> bool {
    // Keep missing fields distinct from explicit rejection or malformed data.
    fn merge(dst: &mut Option<bool>, value: Option<bool>) -> bool {
        let Some(value) = value else { return false };
        if dst.is_some_and(|old| old != value) {
            return false;
        }
        *dst = Some(value);
        true
    }
    s.buddy = None;
    s.agreement_accepted = None;
    s.agreement_checked = false;
    s.inactive_buddy = false;
    s.can_adopt = None;
    let (mut present, mut agreement, mut allowed) = (None, None, None);
    let mut restricted = false;
    if visible.is_some_and(|v| !v["has_buddy"].is_boolean()) {
        return false;
    }
    let mut inactive = false;
    if let Some(list) = list {
        let Some(items) = list["buddies"].as_array() else {
            return false;
        };
        if items
            .iter()
            .any(|v| v.as_object().is_none_or(|o| o.is_empty()))
        {
            return false;
        }
        present = Some(!items.is_empty());
        inactive = !items.is_empty()
            && !items
                .iter()
                .any(|v| v["current_buddy"] == true || v["current_buddy"] == 1);
    }
    for v in [info, list, visible].into_iter().flatten() {
        if let Some(b) = v.get("buddy") {
            let found = match b {
                // A null active slot does not invalidate owned gallery entries.
                Value::Null if list.is_some() && present == Some(true) => Some(true),
                Value::Null => Some(false),
                Value::Object(obj) if !obj.is_empty() => Some(true),
                _ => None,
            };
            if !merge(&mut present, found) {
                return false;
            }
        }
        for (field, dst) in [
            ("has_buddy", &mut present),
            ("agreement_accepted", &mut agreement),
            ("can_adopt", &mut allowed),
        ] {
            if let Some(value) = v.get(field) {
                if !merge(dst, value.as_bool()) {
                    return false;
                }
            }
        }
        restricted |= !eligible(v);
        if v["requires_consent"] == true {
            agreement = Some(false);
        }
    }
    s.buddy = present;
    s.inactive_buddy = inactive;
    s.agreement_accepted = agreement;
    s.can_adopt = if restricted { Some(false) } else { allowed };
    present.is_some()
}

fn project(s: &mut Snapshot, key: &str, v: &Value) -> bool {
    match key {
        "tasks" => {
            let Some(t) = tasks(v, false) else {
                return false;
            };
            s.tasks = t;
            true
        }
        "energy" => {
            s.energy = number(&v["balance"]);
            s.energy.is_some()
        }
        "buddy" => project_buddy(s, Some(v), None),
        "travel" => {
            if !eligible(v) {
                return false;
            }
            s.travel = code(&v["state"]);
            s.limited = v["daily_limit_reached"].as_bool();
            s.trip = code(&v["record_id"]).filter(|id| id.parse::<u64>().is_ok_and(|i| i > 0));
            s.arrival = v["arrival_time"]
                .as_i64()
                .or_else(|| v["arrive_at"].as_i64())
                .and_then(|t| {
                    if t < 10_000_000_000 {
                        t.checked_mul(1000)
                    } else {
                        Some(t)
                    }
                });
            s.travel.is_some()
        }
        "locations" => {
            let Some(items) = v["locations"].as_array() else {
                return false;
            };
            s.locations = items
                .iter()
                .take(50)
                .filter(|l| eligible(l))
                .filter_map(|l| Some((number(&l["id"]).filter(|n| *n > 0)?, label(&l["name"]))))
                .collect();
            true
        }
        "streak" => {
            if !eligible(v) || !eligible(&v["makeup_cards"]) || !eligible(&v["streak"]) {
                return false;
            }
            s.streak = number(&v["streak"]["days"]);
            if s.streak.is_none() {
                return false;
            }
            s.cards = number(&v["makeup_cards"]["balance"]);
            s.cycle = code(&v["streak"]["cycle_id"]).or_else(|| code(&v["cycle_id"]));
            let d = &v["redemption_status"];
            for tier in STREAK_TIERS {
                let flat = d.get(format!("tier_{tier}_status")).and_then(Value::as_str);
                let listed = d["tiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|e| e["tier"] == tier)
                    .collect::<Vec<_>>();
                let item = listed.first().and_then(|e| e["status"].as_str());
                let status = if !eligible(v)
                    || !eligible(d)
                    || listed.iter().any(|e| !eligible(e))
                    || listed.len() > 1
                    || flat.zip(item).is_some_and(|(a, b)| a != b)
                {
                    "unknown"
                } else {
                    flat.or(item).unwrap_or("unknown")
                };
                if status == "unlocked"
                    && (d["independent"] == true || d["mutually_exclusive"] == false)
                    && std::iter::once(d).chain(listed.iter().copied()).all(|v| {
                        v.get("mutually_exclusive").is_none_or(|flag| flag == false)
                            && v.get("independent").is_none_or(|flag| flag == true)
                    })
                {
                    s.independent_tiers.push(tier.into());
                }
                s.tiers.push((
                    tier.into(),
                    if matches!(status, "unlocked" | "locked" | "redeemed" | "claimed") {
                        status.into()
                    } else {
                        "unknown".into()
                    },
                ));
            }
            true
        }
        "calendar" => {
            let Some(cells) = v["cells"].as_array() else {
                return false;
            };
            let mut dates = BTreeSet::new();
            for cell in cells.iter().rev().take(62) {
                let Some(day) = cell["date"]
                    .as_str()
                    .and_then(|v| v.get(..10))
                    .filter(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
                else {
                    continue;
                };
                if !dates.insert(day) {
                    s.makeup_dates.clear();
                    s.days.clear();
                    return false;
                }
                if let Some(score) = number(&cell["score"]) {
                    let yesterday = checkin::local_day(s.at - 86_400_000);
                    let cycle = code(&cell["cycle_id"]).or_else(|| code(&v["cycle_id"]));
                    if (day == yesterday
                        && cycle.as_ref().is_none_or(|id| Some(id) == s.cycle.as_ref())
                        || day < yesterday.as_str() && cycle.is_some() && cycle == s.cycle)
                        && score == 0
                        && eligible(v)
                        && eligible(cell)
                        && cell["can_makeup"] == true
                    {
                        s.makeup_dates.push(day.to_owned());
                    }
                    s.days.push((day.to_owned(), score));
                }
            }
            true
        }
        "draw" => {
            if !eligible(v) {
                return false;
            }
            s.chances = number(&v["chances"]);
            s.chances.is_some()
        }
        "event" => {
            if v["in_period"] == false {
                return true;
            }
            if v["in_period"] != true || !eligible(v) || !eligible(&v["chance"]) {
                return false;
            }
            s.event = code(&v["activity_id"]).or_else(|| code(&v["id"]));
            s.event_chances = number(&v["chance"]["balance"]);
            s.event.is_some()
        }
        "eventTasks" => {
            if v["in_period"] != true
                || !eligible(v)
                || v.get("activity_id").is_some_and(|id| code(id) != s.event)
            {
                s.event = None;
                s.event_chances = None;
                return v["in_period"] == false;
            }
            let Some(t) = tasks(v, true) else {
                s.event = None;
                return false;
            };
            s.event_tasks = t;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activities_block_unknown_paid_conflicting_and_unearned_actions() {
        let mut s = Snapshot::default();
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[
                {"task_code":"unseen","accept_status":"completed"},
                {"task_code":"chat_5","accept_status":"not_accepted","prerequisites":["skill_1"]},
                {"task_code":"skill_1","accept_status":"accepted","progress":{"current":1,"target":1}},
                {"task_code":"expert_5","accept_status":"completed","requires_consent":true}
            ]})
        ));
        assert!(!project(&mut s, "draw", &json!({"chances":1,"cost":2})));
        assert!(project(
            &mut s,
            "event",
            &json!({"activity_id":"A","in_period":true,"chance":{"balance":2}})
        ));
        assert!(!project(
            &mut s,
            "eventTasks",
            &json!({"activity_id":"B","in_period":true,"tasks":[]})
        ));
        assert!(s.choices().is_empty());
        s.tasks[2].state = "claimed".into();
        assert_eq!(
            s.choices(),
            [Choice {
                action: Action::Accept,
                requires_agreement: false,
                target: "chat_5".into()
            }]
        );
    }

    #[test]
    fn event_draw_keeps_real_zero_and_does_not_store_voucher_secrets() {
        let mut a = Activities::default();
        let now = 1_800_000_000_000;
        a.observe(Snapshot {
            at: now,
            event: Some("A".into()),
            event_chances: Some(1),
            ..Default::default()
        });
        let op = a
            .reserve(a.choices(now).remove(0), "op".into(), false, now)
            .unwrap();
        let v = json!({"credit_amount":"6","chance_balance":0,"prize_code":"school_credit_6","coupon":"never-persist"});
        let award = parse_receipt(&op, &v).unwrap();
        assert_eq!(award.balance, Some(0));
        assert_eq!(award.credit, Some(6.));
        assert!(!json!(award).to_string().contains("never-persist"));
        assert!(parse_receipt(&op, &json!({})).is_err());
        assert!(parse_receipt(&op, &json!({"credit":0,"credit_amount":6})).is_err());
        assert!(parse_receipt(&op, &json!({"credit":6,"draw_uuid":"wrong"})).is_err());
    }

    #[test]
    fn adoption_task_state_alone_does_not_determine_buddy_presence() {
        let mut s = Snapshot::default();
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[
                {"task_code":"first_buddy","accept_status":"claimed"},
                {"task_code":"chat_5","accept_status":"not_accepted"}
            ]})
        ));
        assert!(project(&mut s, "buddy", &json!({"buddy":null})));
        assert!(s.choices().is_empty());
        s.tasks[0].state = "not_accepted".into();
        assert!(project(&mut s, "buddy", &json!({"buddy":{"id":1}})));
        assert_eq!(
            s.choices(),
            [Choice {
                action: Action::Accept,
                requires_agreement: false,
                target: "chat_5".into()
            }]
        );
    }

    #[test]
    fn adoption_gallery_conflict_recovery_and_rejection_reasons() {
        let mut s = Snapshot::default();
        let info = json!({"buddy":null,"buddy_visible":false});
        let empty = json!({"buddies":[]});
        assert!(project_ownership(&mut s, Some(&info), Some(&empty), None));
        assert_eq!(s.buddy, Some(false));
        assert_eq!(s.can_adopt, None);
        let owned = json!({"buddies":[{"instance_id":7}]});
        assert!(project_ownership(&mut s, Some(&info), Some(&owned), None));
        assert!(s.inactive_buddy && s.buddy == Some(true));
        for invalid in [
            json!({}),
            json!({"buddies":[null]}),
            json!({"buddies":[],"has_buddy":true}),
        ] {
            assert!(!project_ownership(
                &mut s,
                Some(&info),
                Some(&invalid),
                None
            ));
            assert!(s.buddy.is_none());
        }
        assert_eq!(
            adoption_rejection(br#"{"msg":"first_buddy task not completed: private"}"#),
            "adoption_task_incomplete"
        );
        assert_eq!(
            adoption_rejection(br#"{"message":"missing agreement"}"#),
            "adoption_agreement_required"
        );
        assert_eq!(adoption_rejection(br#"{"msg":"private"}"#), "rejected");
        let now = 1_800_000_000_000;
        let mut a = Activities::default();
        s.at = now;
        assert!(project_ownership(&mut s, Some(&info), Some(&empty), None));
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"completed"}]})
        ));
        s.agreement_checked = true;
        s.agreement_accepted = Some(false);
        a.observe(s.clone());
        a.policy.auto_adopt = true;
        let c = a.choices(now).pop().unwrap();
        assert!(c.requires_agreement);
        assert!(a.reserve(c.clone(), "auto".into(), true, now).is_none());
        a.reserve(c, "manual".into(), false, now).unwrap();
        let mut a: Activities = serde_json::from_value(json!(a)).unwrap();
        a.observe(s.clone());
        assert!(a.automatic(now).is_none());
        assert_eq!(a.history[0].reason, "agreement_unverified");
        s.tasks[0].state = "claimed".into();
        a.observe(s);
        assert_eq!(a.adoption_status(now), AdoptionStatus::InstanceMissing);
        assert!(a.choices(now).is_empty());
    }

    #[test]
    fn retired_consent_does_not_reset_or_authorize_a_saved_activity_policy() {
        let now = 1_800_000_000_000;
        let mut a: Activities = serde_json::from_value(json!({"revision":4, "policy":{
            "autoAdopt":true,"adoptionAgreementConfirmed":true,"destination":8,"collect":true,
            "daily":true,"makeup":true,"tiers":["7d"]
        }}))
        .unwrap();
        // The account-store migration resets the entire policy if valid() is false.
        assert!(a.policy.valid());
        let mut s = Snapshot {
            at: now,
            ..Default::default()
        };
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"completed"}]})
        ));
        assert!(project(&mut s, "buddy", &json!({"buddy":null})));
        a.observe(s);
        assert!(a.choices(now).is_empty());
        assert!(a.automatic(now).is_none());
        assert!(a.policy.auto_adopt && a.policy.collect && a.policy.makeup && a.policy.daily);
        assert_eq!(a.policy.destination, Some(8));
        assert_eq!(a.policy.tiers, ["7d"]);
        assert!(!a.policy.adoption_agreement_confirmed);
        assert_eq!(a.revision, 5);
    }

    #[test]
    fn optional_buddy_route_must_be_a_plain_miss() {
        assert!(missing_buddy_route(br#"{}"#));
        assert!(missing_buddy_route(
            br#"{"code":404,"message":"Not Found"}"#
        ));
        assert!(missing_buddy_route(b"404 page not found\n"));
        for restriction in [
            json!({"code":403}),
            json!({"code":"429"}),
            json!({"code":11140}),
            json!({"code":404,"data":{"can_adopt":false}}),
            json!({"message":"verification required"}),
            json!({"requires_consent":true}),
        ] {
            assert!(!missing_buddy_route(restriction.to_string().as_bytes()));
        }
    }

    #[test]
    fn adoption_never_overrides_buddy_presence_or_restrictions() {
        let mut s = Snapshot::default();
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"completed"}]})
        ));
        let info = json!({"buddy": null});
        for visible in [
            json!({"has_buddy":true}),
            json!({"has_buddy":"false"}),
            json!({"buddy_visible":true}),
            json!({"has_buddy":false,"agreement_accepted":false}),
            json!({"has_buddy":false,"can_adopt":false}),
            json!({"has_buddy":false,"can_adopt":null}),
            json!({"has_buddy":false,"requires_captcha":true}),
            json!({"has_buddy":false,"requires_consent":true}),
            json!({"has_buddy":false,"fee":1}),
        ] {
            project_buddy(&mut s, Some(&info), Some(&visible));
            assert!(s.choices().is_empty(), "{visible}");
        }
        assert!(project_buddy(
            &mut s,
            Some(&info),
            Some(&json!({"has_buddy":false,"buddy_visible":false,"agreement_accepted":true}))
        ));
        assert_eq!(s.choices()[0].action, Action::Adopt);
        assert!(!project_buddy(
            &mut s,
            Some(&json!({"buddy":null,"can_adopt":false})),
            Some(&json!({"has_buddy":false,"can_adopt":true}))
        ));
        assert!(s.choices().is_empty());
    }

    #[test]
    fn first_buddy_acceptance_is_single_only_and_never_bypasses_eligibility() {
        let now = 1_800_000_000_000;
        let task = json!({
            "task_code":"first_buddy", "task_type":"single", "accept_status":"not_accepted",
            "reward_buddy":true, "reward_credit":300
        });
        let mut a = Activities::default();
        let mut snapshot = Snapshot {
            at: now,
            buddy: Some(false),
            ..Default::default()
        };
        assert!(project(&mut snapshot, "tasks", &json!({"tasks":[task]})));
        a.observe(snapshot.clone());
        assert_eq!(a.adoption_status(now), AdoptionStatus::AcceptanceRequired);
        assert!(a.automatic(now).is_none());
        a.policy.auto_adopt = true;
        let accept = a.automatic(now).unwrap();
        assert_eq!(accept.action, Action::Accept);
        assert!(!accept.requires_agreement);
        assert!(a.automatic(now + 300_001).is_none());
        for change in [
            json!({"task_type":"auto"}),
            json!({"task_type":"beginner"}),
            json!({"task_type":"unreviewed"}),
            json!({"task_type":null}),
            json!({"locked":true}),
            json!({"has_reward":false}),
            json!({"reward_buddy":false}),
            json!({"requires_payment":true}),
            json!({"requires_captcha":true}),
            json!({"requires_consent":true}),
            json!({"prerequisites":["chat_5"]}),
            json!({"prerequisite_met":false}),
            json!({"accept_status":"accepted"}),
            json!({"accept_status":"in_progress"}),
            json!({"accept_status":"claimed"}),
            json!({"accept_status":"unknown"}),
        ] {
            let mut changed = task.clone();
            changed
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let mut s = snapshot.clone();
            assert!(project(&mut s, "tasks", &json!({"tasks":[changed]})));
            assert!(s.choices().is_empty(), "{changed}");
        }
        for buddy in [
            json!({}),
            json!({"buddy":{"id":1}}),
            json!({"buddy":null,"can_adopt":false}),
            json!({"buddy":null,"fee":1}),
            json!({"buddy":null,"requires_captcha":true}),
        ] {
            let mut s = snapshot.clone();
            project(&mut s, "buddy", &buddy);
            assert!(s.choices().is_empty(), "{buddy}");
        }
        let op = a.reserve(accept, "op".into(), true, now).unwrap();
        for status in ["accepted", "already_accepted"] {
            assert!(parse_receipt(
                &op,
                &json!({"results":[{"task_code":"first_buddy","status":status}]})
            )
            .is_ok());
        }
        assert!(
            parse_receipt(
                &op,
                &json!({"results":[{"task_code":"other","status":"error"}]})
            )
            .unwrap_err()
            .uncertain
        );
        assert!(
            !parse_receipt(
                &op,
                &json!({"results":[{"task_code":"first_buddy","status":"error"}]})
            )
            .unwrap_err()
            .uncertain
        );
        a.history[0].outcome = Outcome::Rejected;
        assert_eq!(a.adoption_status(now), AdoptionStatus::AcceptanceRejected);
        assert!(a.choices(now).is_empty());
        let tomorrow = now + 86_400_000;
        snapshot.at = tomorrow;
        a.observe(snapshot.clone());
        assert_eq!(a.automatic(tomorrow).unwrap().action, Action::Accept);
        a.adopted = true;
        assert!(a.choices(tomorrow).is_empty());
    }

    #[test]
    fn adoption_requires_an_open_first_buddy_task_and_prior_agreement() {
        let now = 1_800_000_000_000;
        let mut s = Snapshot {
            at: now,
            ..Default::default()
        };
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"completed"}]})
        ));
        assert!(project(
            &mut s,
            "buddy",
            &json!({"buddy":null,"can_adopt":true})
        ));
        assert!(s.choices().is_empty());
        assert!(project(
            &mut s,
            "buddy",
            &json!({"buddy":null,"can_adopt":true,"agreement_accepted":true})
        ));
        assert_eq!(s.choices()[0].action, Action::Adopt);
        let mut a = Activities::default();
        a.observe(s);
        assert_eq!(a.adoption_status(now), AdoptionStatus::Ready);
        assert!(a.automatic(now).is_none());
        assert!(json!(a.policy).get("autoAdopt").is_none());
        a.policy.auto_adopt = true;
        assert_eq!(json!(a.policy)["autoAdopt"], true);
        assert!(a.policy.active());
        assert_eq!(a.automatic(now).unwrap().action, Action::Adopt);
        assert!(a.automatic(now + 300_001).is_none());
        assert!(
            !serde_json::from_value::<Policy>(json!({}))
                .unwrap()
                .auto_adopt
        );
        for key in ["accept", "claim"] {
            assert!(
                !serde_json::from_value::<Policy>(json!({ (key): ["first_buddy"] }))
                    .unwrap()
                    .valid()
            );
        }
        for invalid in [
            json!({"buddy":{} }),
            json!({"buddy":false}),
            json!({"has_buddy":true}),
            json!({"buddy":{"id":1}}),
            json!({"agreement_accepted":false}),
            json!({"agreement_accepted":"true"}),
            json!({"can_adopt":false}),
            json!({"can_adopt":null}),
            json!({"requires_consent":true}),
            json!({"requires_captcha":true}),
            json!({"fee":1}),
            json!({"is_free":false}),
        ] {
            let mut v = json!({"buddy":null,"can_adopt":true,"agreement_accepted":true});
            v.as_object_mut()
                .unwrap()
                .extend(invalid.as_object().unwrap().clone());
            let mut snapshot = a.snapshot.clone();
            project(&mut snapshot, "buddy", &v);
            assert!(snapshot.choices().is_empty(), "{v}");
            if v["can_adopt"].is_null() {
                let mut observed = Activities::default();
                observed.observe(snapshot);
                assert_eq!(observed.adoption_status(now), AdoptionStatus::Unknown);
            }
        }
        for change in [
            json!({"accept_status":"unknown","progress":{"current":1,"target":1}}),
            json!({"accept_status":"claimed"}),
            json!({"accept_status":"not_accepted","task_type":"auto","progress":{"current":1,"target":1}}),
            json!({"accept_status":"accepted"}),
            json!({"accept_status":"in_progress","task_type":"beginner"}),
            json!({"reward_buddy":false}),
            json!({"locked":true}),
            json!({"prerequisite_met":false}),
            json!({"prerequisites":["chat_5"]}),
            json!({"requires_payment":true}),
            json!({"requires_consent":true}),
        ] {
            let mut task = json!({"task_code":"first_buddy","accept_status":"completed"});
            task.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let mut snapshot = a.snapshot.clone();
            assert!(project(&mut snapshot, "tasks", &json!({"tasks":[task]})));
            assert!(snapshot.choices().is_empty(), "{task}");
        }
        let choice = a.automatic(now).unwrap();
        a.reserve(choice, "rejected".into(), true, now).unwrap();
        a.history[0].outcome = Outcome::Rejected;
        assert_eq!(a.adoption_status(now), AdoptionStatus::Rejected);
        assert!(a.automatic(now).is_none());
        let next = now + 86_400_000;
        a.snapshot.at = next;
        assert_eq!(a.automatic(next).unwrap().action, Action::Adopt);
    }

    #[test]
    fn existing_buddy_consumes_only_first_adoption_and_fences_later_empty_reads() {
        let now = 1_800_000_000_000;
        let mut a = Activities::default();
        a.policy.auto_adopt = true;
        a.policy.collect = true;
        a.observe(Snapshot {
            at: now,
            buddy: Some(true),
            ..Default::default()
        });
        assert!(a.policy.collect && !a.policy.auto_adopt);
        assert_eq!(a.revision, 1);
        assert!(a.history.is_empty());
        let mut a: Activities = serde_json::from_value(json!(a)).unwrap();
        let mut s = Snapshot {
            at: now,
            ..Default::default()
        };
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"completed"}]})
        ));
        assert!(project(
            &mut s,
            "buddy",
            &json!({"buddy":null,"agreement_accepted":true,"can_adopt":true})
        ));
        assert_eq!(s.choices()[0].action, Action::Adopt);
        a.observe(s);
        assert!(a.choices(now).is_empty());
        assert_eq!(a.adoption_status(now), AdoptionStatus::Adopted);
    }

    #[test]
    fn workbuddy_rewards_reject_implicit_success() {
        for bad in [
            r#"{"code":"500","data":{"credit":20}}"#,
            r#"{"code":0,"success":false,"data":{"buddy":null,"can_adopt":true}}"#,
            r#"{"code":0,"data":{"success":false,"buddy":null,"can_adopt":true}}"#,
            r#"{"data":{}}"#,
            "<!DOCTYPE html>",
        ] {
            assert!(data(StatusCode::OK, bad.as_bytes()).is_err());
        }
        assert!(data(StatusCode::OK, br#"{"code":"0","data":{}}"#).is_ok());
    }
    #[test]
    fn streak_automation_respects_card_reserve_cycle_and_conflicting_tier_flags() {
        let now = 1_800_000_000_000;
        let mut a = Activities::default();
        a.policy.daily = true;
        a.policy.makeup = true;
        a.policy.keep_cards = 1;
        a.policy.tiers = vec!["7d".into(), "14d".into(), "28d".into()];
        let yesterday = checkin::local_day(now - 86_400_000);
        let mut s = Snapshot {
            at: now,
            ..Default::default()
        };
        assert!(project(
            &mut s,
            "streak",
            &json!({
                "streak":{"days":14,"cycle_id":"cycle1"}, "makeup_cards":{"balance":2},
                "redemption_status":{"independent":true,"tiers":[
                    {"tier":"7d","status":"unlocked","independent":false},
                    {"tier":"14d","status":"unlocked"},
                    {"tier":"28d","status":"locked"}
                ]}
            })
        ));
        assert!(project(
            &mut s,
            "calendar",
            &json!({"cells":[{"date":yesterday,"score":0,"can_makeup":true}]})
        ));
        assert_eq!(s.independent_tiers, ["14d"]);
        a.observe(s);
        assert_eq!(a.automatic(now).unwrap().action, Action::Makeup);
        a.snapshot.cards = Some(1);
        assert_eq!(
            a.automatic(now).unwrap(),
            Choice {
                action: Action::Redeem,
                requires_agreement: false,
                target: "14d".into()
            }
        );
        a.snapshot.cycle = None;
        assert!(a.automatic(now).is_none());
        a.snapshot.cards = Some(3);
        a.snapshot.makeup_dates.clear();
        assert!(a.automatic(now).is_none());
    }

    #[test]
    fn workbuddy_rewards_require_facts_before_consumption() {
        let mut s = Snapshot {
            at: 1_800_000_000_000,
            ..Default::default()
        };
        let yesterday = checkin::local_day(s.at - 86_400_000);
        assert!(project(
            &mut s,
            "calendar",
            &json!({"cells":[{"date":yesterday,"can_makeup":true}]})
        ));
        assert!(project(
            &mut s,
            "streak",
            &json!({"streak":{"days":7},"makeup_cards":{"balance":1},"redemption_status":{"tiers":[{"tier":"7d","status":"unlocked"}],"tier_7d_status":"locked"}})
        ));
        assert!(project(&mut s, "buddy", &json!({"buddy":{"id":1}})));
        assert!(project(&mut s, "travel", &json!({"state":"arrived"})));
        assert!(s.choices().is_empty());
        assert!(project(
            &mut s,
            "calendar",
            &json!({"cells":[{"date":yesterday,"score":0,"can_makeup":true}]})
        ));
        assert_eq!(s.choices()[0].action, Action::Makeup);
    }
    #[test]
    fn workbuddy_rewards_selected_tasks_never_trigger_travel() {
        let now = 1_800_000_000_000;
        let mut a = Activities::default();
        a.policy.claim = vec!["absent".into()];
        a.observe(Snapshot {
            at: now,
            buddy: Some(true),
            travel: Some("arrived".into()),
            trip: Some("3".into()),
            ..Default::default()
        });
        assert!(a.automatic(now).is_none());
        a.policy.collect = true;
        let c = a.automatic(now).unwrap();
        assert!(a.reserve(c.clone(), "a".into(), true, now).is_some());
        let mut restored: Activities =
            serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        restored.observe(a.snapshot);
        assert!(restored.reserve(c, "b".into(), true, now).is_none());
    }
    #[test]
    fn workbuddy_rewards_draw_budget_survives_reboot_and_does_not_grow() {
        let now = 1_800_000_000_000;
        let mut a = Activities::default();
        a.policy.draws = 4;
        a.policy.keep_chances = 1;
        a.observe(Snapshot {
            at: now,
            chances: Some(2),
            event: Some("event".into()),
            event_chances: Some(7),
            ..Default::default()
        });
        let c = a.automatic(now).unwrap();
        assert_eq!(c.action, Action::Draw);
        a.reserve(c, "abc".into(), true, now).unwrap();
        a.history[0].outcome = Outcome::Confirmed;
        a.observe(Snapshot {
            at: now + 1,
            chances: Some(10),
            ..Default::default()
        });
        assert!(a.automatic(now + 1).is_none());
        assert_eq!(a.policy.draws, 0);
        assert_eq!(a.choices(now + 1).len(), 1);
        assert!(a.choices(now + 600_000).is_empty());
    }
}
