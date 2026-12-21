//! Fixed-origin WorkBuddy CN operations. Never synthesize client activity.
use super::*;
use crate::domain::accounts::{checkin, workbuddy_rewards::*};
use std::collections::BTreeSet;

const BUDDY_INFO_PATH: &str = "/activity/growth/buddy/info";
const BUDDY_VISIBLE_PATH: &str = "/v2/activity/growth/buddy/visible";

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
    pub tasks: bool,
    pub travel: bool,
    pub streak: bool,
    pub draw: bool,
    pub event: bool,
}
impl ReadSet {
    pub fn include(&mut self, a: Action) {
        match a {
            Action::Adopt => self.adoption = true,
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
        let a = self.account;
        let profile = CodeBuddyAccountProfile::parse_for(a.provider_type, a.profile.as_ref())
            .map_err(|_| fail("unsupported"))?;
        let identity = buddy_product_policy(a.provider_type, profile.site)
            .map_err(|_| fail("unsupported"))?
            .client_identity;
        let token = profile_access_token(a).map_err(|_| fail("auth"))?;
        let site = if path.starts_with("/portal/") {
            "https://www.codebuddy.cn"
        } else {
            "https://copilot.tencent.com"
        };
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
                .header("Origin", "https://www.codebuddy.cn")
                .header("Referer", "https://www.codebuddy.cn/")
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
        ) && matches!(path, BUDDY_INFO_PATH | BUDDY_VISIBLE_PATH)
            && delay.is_none()
            && missing_buddy_route(&bytes)
        {
            return Err(fail("status_unavailable"));
        }
        data(status, &bytes).map_err(|mut e| {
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
            ("tasks", "/v2/activity/growth/tasks"),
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
            if snap.buddy != Some(true)
                && (name == "travel" || name == "locations" && read.adoption)
            {
                continue;
            }
            let result = if name == "buddy" && (read.adoption || read.travel) {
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
        Ok(snap)
    }
    async fn read_buddy(&self, snap: &mut Snapshot, path: &str) -> Result<bool, Failure> {
        // Keep both reads on the account's fixed growth origin. Only a route
        // miss may fall back to one source. A failed probe cannot grant rights.
        let info = match self.request(path, None).await {
            Ok(v) => Some(v),
            Err(e) if e.reason == "status_unavailable" => None,
            Err(e) => return Err(e),
        };
        let probe = info.as_ref().is_none_or(|v| {
            v.get("buddy").is_none()
                || (v["buddy"].is_null()
                    && eligible(v)
                    && v["can_adopt"] != false
                    && v["agreement_accepted"] != false
                    && (v.get("can_adopt").is_none() || v.get("agreement_accepted").is_none()))
        });
        let visible = if probe {
            match self.request(BUDDY_VISIBLE_PATH, None).await {
                Ok(v) => Some(v),
                Err(e) if e.reason == "status_unavailable" => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        Ok(project_buddy(snap, info.as_ref(), visible.as_ref()))
    }
    pub async fn submit(&self, op: &Operation) -> Result<Award, Failure> {
        use Action::*;
        let t = &op.target;
        if !valid_code(t) {
            return Err(fail("invalid_target"));
        }
        let (path, body) = match op.action {
            Adopt => ("/activity/growth/buddy/first".into(), json!({})),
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

fn parse_receipt(op: &Operation, v: &Value) -> Result<Award, Failure> {
    use Action::*;
    let t = &op.target;
    if op.action == Accept {
        let items = v["results"]
            .as_array()
            .ok_or_else(|| fail("missing_result"))?;
        if items.len() != 1
            || items[0]["task_code"] != t.as_str()
            || !matches!(
                items[0]["status"].as_str(),
                Some("accepted" | "already_accepted")
            )
        {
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
            || key != "first_buddy" && t["task_type"] == "auto" && state == "not_accepted";
        out.push(Task {
            reviewed: reviewed_task(&key, school),
            prerequisites,
            code: key,
            title: label(&t["title"]),
            state: if matches!(state, "claimed" | "completed" | "not_accepted" | "accepted") {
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
    s.can_adopt = None;
    let (mut present, mut agreement, mut allowed) = (None, None, None);
    let mut restricted = false;
    if visible.is_some_and(|v| !v["has_buddy"].is_boolean()) {
        return false;
    }
    for v in [info, visible].into_iter().flatten() {
        if let Some(b) = v.get("buddy") {
            let found = match b {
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
        restricted |= !eligible(v) || v.get("buddy_visible").is_some_and(|x| x != true);
        if v["requires_consent"] == true {
            agreement = Some(false);
        }
    }
    s.buddy = present;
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
            if !eligible(v) || !eligible(&v["makeup_cards"]) {
                return false;
            }
            s.streak = number(&v["streak"]["days"]);
            s.cards = number(&v["makeup_cards"]["balance"]);
            s.cycle = code(&v["streak"]["cycle_id"]).or_else(|| code(&v["cycle_id"]));
            let d = &v["redemption_status"];
            for tier in ["7d", "14d", "28d"] {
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
                    && d["mutually_exclusive"] != true
                    && !listed.iter().any(|e| e["mutually_exclusive"] == true)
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
            s.streak.is_some()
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
        assert!(s.choices(false).is_empty());
        s.tasks[2].state = "claimed".into();
        assert_eq!(
            s.choices(false),
            [Choice {
                action: Action::Accept,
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
        assert!(s.choices(true).is_empty());
        s.tasks[0].state = "not_accepted".into();
        assert!(project(&mut s, "buddy", &json!({"buddy":{"id":1}})));
        assert_eq!(
            s.choices(false),
            [Choice {
                action: Action::Accept,
                target: "chat_5".into()
            }]
        );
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
    fn prior_consent_never_overrides_buddy_presence_or_restrictions() {
        let mut s = Snapshot::default();
        assert!(project(
            &mut s,
            "tasks",
            &json!({"tasks":[{"task_code":"first_buddy","accept_status":"accepted"}]})
        ));
        let info = json!({"buddy": null});
        for visible in [
            json!({"has_buddy":true}),
            json!({"has_buddy":"false"}),
            json!({"buddy_visible":true}),
            json!({"has_buddy":false,"buddy_visible":false}),
            json!({"has_buddy":false,"agreement_accepted":false}),
            json!({"has_buddy":false,"can_adopt":false}),
            json!({"has_buddy":false,"can_adopt":null}),
            json!({"has_buddy":false,"requires_captcha":true}),
            json!({"has_buddy":false,"requires_consent":true}),
            json!({"has_buddy":false,"fee":1}),
        ] {
            project_buddy(&mut s, Some(&info), Some(&visible));
            assert!(s.choices(true).is_empty(), "{visible}");
        }
        assert!(project_buddy(
            &mut s,
            Some(&info),
            Some(&json!({"has_buddy":false,"agreement_accepted":true}))
        ));
        assert_eq!(s.choices(false)[0].action, Action::Adopt);
        assert!(!project_buddy(
            &mut s,
            Some(&json!({"buddy":null,"can_adopt":false})),
            Some(&json!({"has_buddy":false,"can_adopt":true}))
        ));
        assert!(s.choices(true).is_empty());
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
        assert!(s.choices(false).is_empty());
        assert!(project(
            &mut s,
            "buddy",
            &json!({"buddy":null,"can_adopt":true,"agreement_accepted":true})
        ));
        assert_eq!(s.choices(false)[0].action, Action::Adopt);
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
            assert!(snapshot.choices(false).is_empty(), "{v}");
            assert!(snapshot.choices(true).is_empty(), "{v}");
            if v["can_adopt"].is_null() {
                let mut observed = Activities::default();
                observed.observe(snapshot);
                assert_eq!(observed.adoption_status(now), AdoptionStatus::Unknown);
            }
        }
        for change in [
            json!({"accept_status":"unknown","progress":{"current":1,"target":1}}),
            json!({"accept_status":"claimed"}),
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
            assert!(snapshot.choices(false).is_empty(), "{task}");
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
        assert_eq!(s.choices(false)[0].action, Action::Adopt);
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
        assert!(s.choices(false).is_empty());
        assert!(project(
            &mut s,
            "calendar",
            &json!({"cells":[{"date":yesterday,"score":0,"can_makeup":true}]})
        ));
        assert_eq!(s.choices(false)[0].action, Action::Makeup);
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
