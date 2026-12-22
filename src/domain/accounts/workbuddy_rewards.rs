//! Account-scoped WorkBuddy activity state. No upstream payload or token is persisted.
use super::checkin::local_day;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

// Identifies the first-reward terms shown in the confirmation UI. A policy
// update or a choice echoed without the separate confirmation cannot sign.
pub(crate) const FIRST_BUDDY_TERMS: &str = "first-buddy-cn-7a20b855";
pub(crate) const FIRST_BUDDY_TASK: &str = "first_buddy";
pub(crate) const STREAK_TIERS: [&str; 3] = ["7d", "14d", "28d"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Action {
    Adopt,
    Accept,
    Claim,
    Depart,
    Collect,
    Makeup,
    Redeem,
    Draw,
    EventClaim,
    EventDraw,
}

impl Action {
    pub fn draw(self) -> bool {
        matches!(self, Self::Draw | Self::EventDraw)
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Policy {
    pub daily: bool,
    pub accept: Vec<String>,
    pub claim: Vec<String>,
    // Older account stores reject unknown policy fields. Clearing the option
    // must allow a rollback even if this account has saved travel settings.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub auto_adopt: bool,
    // Read old stores only. A local declaration is no longer evidence of consent.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub adoption_agreement_confirmed: bool,
    pub destination: Option<u32>,
    pub collect: bool,
    pub repeat: bool,
    pub makeup: bool,
    pub keep_cards: u32,
    pub tiers: Vec<String>,
    pub draws: u32,
    pub keep_chances: u32,
    pub event: Option<String>,
    pub event_tasks: Vec<String>,
    pub event_draws: u32,
    pub keep_event_chances: u32,
}
pub(crate) fn valid_code(code: &str) -> bool {
    (1..=96).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        && !matches!(code, "." | "..")
}

// Only reviewed ordinary tasks have a write path. Other upstream tasks stay visible.
pub(crate) fn reviewed_task(code: &str, event: bool) -> bool {
    if event {
        matches!(
            code,
            "task_student_verify"
                | "share_invite"
                | "chat_3_times"
                | "desktop_chat_1_time"
                | "expert_use"
        )
    } else {
        matches!(
            code,
            "first_buddy"
                | "create_canvas"
                | "template_5"
                | "expert_5"
                | "Expert_team_use_3"
                | "skill_1"
                | "automation_1"
                | "playbook_prompt"
                | "Expert_lighthouse"
                | "Buddy_App"
                | "Buddy_App_QQ"
                | "Hp_Appearance"
                | "chat_5"
                | "Model_chat_GLM5.2"
                | "black_cat"
                | "RichMeow_Chat"
                | "Library_read"
                | "WorkBuddy_Valorant"
                | "wb_wechat_oa_subscribe_task"
                | "Expert_Philanthropy"
        )
    }
}

impl Policy {
    pub fn valid(&self) -> bool {
        self.accept
            .iter()
            .all(|v| reviewed_task(v, false) && v != "first_buddy")
            && self
                .claim
                .iter()
                .all(|v| reviewed_task(v, false) && v != "first_buddy")
            && self.event_tasks.iter().all(|v| reviewed_task(v, true))
            && self.draws <= 20
            && self.event_draws <= 20
            && self.destination != Some(0)
            && self.event.as_deref().is_none_or(valid_code)
            && [&self.accept, &self.claim, &self.event_tasks, &self.tiers]
                .into_iter()
                .all(|items| {
                    items.len() <= 100
                        && items.iter().all(|v| valid_code(v))
                        && items.iter().collect::<BTreeSet<_>>().len() == items.len()
                })
            && self
                .tiers
                .iter()
                .all(|v| STREAK_TIERS.contains(&v.as_str()))
            && (self.event.is_some() || (self.event_draws == 0 && self.event_tasks.is_empty()))
    }
    pub fn active(&self) -> bool {
        self.daily
            || !self.accept.is_empty()
            || !self.claim.is_empty()
            || self.auto_adopt
            || self.destination.is_some()
            || self.collect
            || self.makeup
            || !self.tiers.is_empty()
            || self.draws > 0
            || !self.event_tasks.is_empty()
            || self.event_draws > 0
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Task {
    pub code: String,
    pub title: String,
    pub state: String,
    pub task_type: String,
    pub description: String,
    pub reward_buddy: Option<bool>,
    pub reward_energy: Option<u32>,
    pub current: Option<u32>,
    pub target: Option<u32>,
    pub locked: bool,
    pub reviewed: bool,
    pub prerequisites: Vec<String>,
    pub cycle: Option<String>,
    pub credit: Option<f64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Snapshot {
    pub at: i64,
    pub missing: Vec<String>,
    pub tasks: Vec<Task>,
    pub event_tasks: Vec<Task>,
    pub event: Option<String>,
    pub energy: Option<u32>,
    pub streak: Option<u32>,
    pub cards: Option<u32>,
    pub cycle: Option<String>,
    pub tiers: Vec<(String, String)>,
    pub independent_tiers: Vec<String>,
    pub days: Vec<(String, u32)>,
    pub makeup_dates: Vec<String>,
    pub agreement_accepted: Option<bool>,
    // Only a direct, well-formed agreement query can offer in-app signing.
    pub agreement_checked: bool,
    // Optional comparison on explicit refresh only. Never a write authority.
    pub web_task_state: Option<String>,
    pub inactive_buddy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub can_adopt: Option<bool>,
    pub buddy: Option<bool>,
    pub travel: Option<String>,
    pub limited: Option<bool>,
    pub trip: Option<String>,
    pub arrival: Option<i64>,
    pub locations: Vec<(u32, String)>,
    pub chances: Option<u32>,
    pub event_chances: Option<u32>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Award {
    pub credit: Option<f64>,
    pub energy: Option<u32>,
    pub cards: Option<u32>,
    pub chances: Option<u32>,
    pub prize: Option<String>,
    pub balance: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    Pending,
    Confirmed,
    Rejected,
    Reconciled,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Operation {
    pub id: String,
    pub action: Action,
    pub target: String,
    pub scope: String,
    pub at: i64,
    pub automatic: bool,
    pub outcome: Outcome,
    pub award: Option<Award>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreement_version: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Activities {
    pub principal: String,
    pub revision: u64,
    pub version: u64,
    pub policy: Policy,
    pub snapshot: Snapshot,
    pub history: Vec<Operation>,
    pub next_at: i64,
    pub retry_at: i64,
    pub refresh_due: bool,
    pub quota_pending: bool,
    pub quota_at: i64,
    pub quota_attempts: u8,
    pub last_error: Option<String>,
    pub regular_budget: Option<(String, u32)>,
    pub event_budget: Option<(String, u32)>,
    pub departed: bool,
    // First adoption is permanent for this principal, even after history compaction.
    pub adopted: bool,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AdoptionStatus {
    Unknown,
    AcceptanceRequired,
    AcceptancePending,
    AcceptanceRejected,
    TaskRequired,
    AgreementUnknown,
    InstanceMissing,
    AgreementRequired,
    EligibilityRequired,
    CanAttempt,
    Ready,
    Pending,
    Rejected,
    Adopted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Choice {
    pub action: Action,
    pub target: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_agreement: bool,
}

impl Snapshot {
    fn available(&self, task: &Task) -> bool {
        !task.locked
            && task.reviewed
            && reviewed_task(&task.code, false)
            && task.prerequisites.iter().all(|code| {
                self.tasks
                    .iter()
                    .any(|p| &p.code == code && p.state == "claimed")
            })
    }

    pub fn first_task(&self) -> Option<&Task> {
        self.tasks.iter().find(|t| t.code == FIRST_BUDDY_TASK)
    }

    fn adoption_status(&self) -> AdoptionStatus {
        use AdoptionStatus::*;
        match self.buddy {
            Some(true) => return Adopted,
            None => return Unknown,
            Some(false) => {}
        }
        let Some(task) = self.first_task() else {
            return Unknown;
        };
        // The single variant needs an explicit acceptance before real use
        // can count. Auto and beginner tasks never take this write path.
        let can_apply = self.can_adopt != Some(false)
            && self.available(task)
            && task.reward_buddy != Some(false);
        match task.state.as_str() {
            "not_accepted" if task.task_type == "single" => {
                return if can_apply {
                    AcceptanceRequired
                } else {
                    EligibilityRequired
                };
            }
            "not_accepted" | "accepted" | "in_progress" => return TaskRequired,
            "claimed" => return InstanceMissing,
            "completed" => {}
            _ => return Unknown,
        }
        if !can_apply {
            return EligibilityRequired;
        }
        match self.agreement_accepted {
            None => AgreementUnknown,
            Some(false) => AgreementRequired,
            Some(true) if self.can_adopt == Some(true) => Ready,
            Some(true) => CanAttempt,
        }
    }

    fn yesterday(&self) -> String {
        local_day(self.at.saturating_sub(86_400_000))
    }
    pub fn choices(&self) -> Vec<Choice> {
        use Action::*;
        let mut out = vec![];
        let adoption = self.adoption_status();
        let mut add = |action, target: &str| {
            out.push(Choice {
                action,
                target: target.to_owned(),
                requires_agreement: action == Adopt
                    && adoption == AdoptionStatus::AgreementRequired,
            })
        };
        if adoption == AdoptionStatus::AcceptanceRequired {
            add(Accept, FIRST_BUDDY_TASK);
        } else if matches!(adoption, AdoptionStatus::Ready | AdoptionStatus::CanAttempt)
            || (adoption == AdoptionStatus::AgreementRequired && self.agreement_checked)
        {
            add(Adopt, FIRST_BUDDY_TASK);
        }
        let waiting_for_buddy =
            self.buddy != Some(true) && self.tasks.iter().any(|p| p.code == "first_buddy");
        for t in &self.tasks {
            if waiting_for_buddy || t.code == "first_buddy" || !self.available(t) {
                continue;
            }
            if t.state == "not_accepted" {
                add(Accept, &t.code)
            }
            if t.state == "completed" {
                add(Claim, &t.code)
            }
        }
        if self.buddy == Some(true) && !self.inactive_buddy {
            match self.travel.as_deref() {
                Some("idle") if self.limited == Some(false) => {
                    for (id, _) in &self.locations {
                        add(Depart, &id.to_string())
                    }
                }
                Some("arrived") => {
                    if let Some(id) = &self.trip {
                        add(Collect, id)
                    }
                }
                _ => {}
            }
        }
        if self.cards.unwrap_or(0) > 0 {
            for day in &self.makeup_dates {
                if self.days.contains(&(day.clone(), 0)) {
                    add(Makeup, day);
                }
            }
        }
        for (tier, state) in &self.tiers {
            if state == "unlocked" {
                add(Redeem, tier)
            }
        }
        if self.chances.unwrap_or(0) > 0 {
            add(Draw, "growth")
        }
        if let Some(event) = &self.event {
            for t in &self.event_tasks {
                if t.state == "completed" && !t.locked && t.reviewed && reviewed_task(&t.code, true)
                {
                    add(EventClaim, &t.code)
                }
            }
            if self.event_chances.unwrap_or(0) > 0 {
                add(EventDraw, event)
            }
        }
        out
    }
    pub fn scope(&self, c: &Choice) -> String {
        match c.action {
            Action::Claim | Action::Accept => self
                .tasks
                .iter()
                .find(|t| t.code == c.target)
                .and_then(|t| t.cycle.clone())
                .unwrap_or_default(),
            Action::Makeup | Action::Redeem => self.cycle.clone().unwrap_or_default(),
            Action::EventClaim | Action::EventDraw => self.event.clone().unwrap_or_default(),
            Action::Depart | Action::Draw => local_day(self.at),
            _ => String::new(),
        }
    }
}

impl Activities {
    // A read or a manual operation can create a record without saving a
    // policy. A saved policy (including clearing every option) always wins.
    pub fn needs_streak_defaults(&self) -> bool {
        self.revision == 0
            && !self.policy.daily
            && !self.policy.makeup
            && self.policy.tiers.is_empty()
    }

    // Keep Policy::default() inert for explicit clears, restore and partial
    // API inputs. Apply these defaults only to a saved, active CN binding.
    pub fn apply_streak_defaults(&mut self) {
        if self.needs_streak_defaults() {
            self.policy.daily = true;
            self.policy.makeup = true;
            self.policy.tiers = STREAK_TIERS.map(str::to_owned).into();
        }
    }

    pub fn adopted(&self) -> bool {
        self.adopted
            || self.snapshot.buddy == Some(true)
            || self.history.iter().any(|op| {
                op.action == Action::Adopt
                    && matches!(op.outcome, Outcome::Confirmed | Outcome::Reconciled)
            })
    }

    pub fn adoption_status(&self, now: i64) -> AdoptionStatus {
        if self.adopted() {
            return AdoptionStatus::Adopted;
        }
        let status = self.snapshot.adoption_status();
        if status == AdoptionStatus::InstanceMissing {
            return AdoptionStatus::InstanceMissing;
        }
        if let Some(op) = self
            .history
            .iter()
            .rev()
            .find(|op| op.action == Action::Adopt)
        {
            if op.outcome == Outcome::Pending {
                return AdoptionStatus::Pending;
            }
            if op.outcome == Outcome::Rejected
                && op.reason != "agreement_unverified"
                && local_day(op.at) == local_day(now)
            {
                return AdoptionStatus::Rejected;
            }
        }
        // The first task is once per principal. Its instance ID can appear
        // only after acceptance, so a changed ID must not authorize a replay.
        if let Some(op) = self
            .history
            .iter()
            .rev()
            .find(|op| op.action == Action::Accept && op.target == FIRST_BUDDY_TASK)
        {
            if op.outcome == Outcome::Pending {
                return AdoptionStatus::AcceptancePending;
            }
            if status == AdoptionStatus::AcceptanceRequired {
                if op.outcome != Outcome::Rejected {
                    return AdoptionStatus::AcceptancePending;
                }
                if local_day(op.at) == local_day(now) {
                    return AdoptionStatus::AcceptanceRejected;
                }
            }
        }
        status
    }

    fn spent(&self, action: Action) -> u32 {
        self.history
            .iter()
            .filter(|op| {
                op.action == action
                    && op.outcome != Outcome::Rejected
                    && local_day(op.at) == local_day(self.snapshot.at)
            })
            .count() as u32
    }
    pub fn choices(&self, now: i64) -> Vec<Choice> {
        let s = &self.snapshot;
        if s.at <= 0
            || !(0..=300_000).contains(&now.saturating_sub(s.at))
            || local_day(s.at) != local_day(now)
            || self.retry_at > now
        {
            return vec![];
        }
        s.choices()
            .into_iter()
            .filter(|c| {
                if c.action == Action::Adopt && self.adopted() {
                    return false;
                }
                if c.action == Action::Accept && c.target == FIRST_BUDDY_TASK {
                    return self.adoption_status(now) == AdoptionStatus::AcceptanceRequired;
                }
                let scope = s.scope(c);
                !self.history.iter().any(|op| {
                    if op.outcome == Outcome::Pending {
                        if matches!(
                            op.action,
                            Action::Claim | Action::Accept | Action::EventClaim
                        ) {
                            let related = op.action == c.action
                                || matches!(
                                    (op.action, c.action),
                                    (Action::Claim, Action::Accept)
                                        | (Action::Accept, Action::Claim)
                                );
                            return related && op.target == c.target && op.scope == scope;
                        }
                        return op.action == c.action
                            || matches!(
                                (c.action, op.action),
                                (Action::Depart | Action::Collect, Action::Adopt)
                                    | (Action::Depart, Action::Collect)
                                    | (Action::Collect, Action::Depart)
                                    | (Action::Redeem, Action::Makeup)
                                    | (Action::Makeup, Action::Redeem)
                            );
                    }
                    op.action == c.action
                        && op.scope == scope
                        && op.target == c.target
                        && if op.outcome == Outcome::Rejected {
                            op.reason != "agreement_unverified"
                                && local_day(op.at) == local_day(now)
                        } else if c.action.draw() {
                            op.at >= s.at
                        } else if c.action == Action::Depart {
                            op.at >= s.at || (s.at - op.at) < 300_000
                        } else {
                            true
                        }
                })
            })
            .collect()
    }
    pub fn automatic(&self, now: i64) -> Option<Choice> {
        let p = &self.policy;
        let s = &self.snapshot;
        self.choices(now).into_iter().find(|c| match c.action {
            Action::Adopt => p.auto_adopt && !c.requires_agreement,
            Action::Accept if c.target == FIRST_BUDDY_TASK => p.auto_adopt,
            Action::Accept => p.accept.contains(&c.target),
            Action::Claim => p.claim.contains(&c.target),
            Action::Depart => {
                p.destination.is_some_and(|n| n.to_string() == c.target)
                    && (!self.departed
                        || p.repeat
                            && self
                                .history
                                .iter()
                                .rev()
                                .find(|o| {
                                    matches!(o.action, Action::Depart | Action::Collect)
                                        && matches!(
                                            o.outcome,
                                            Outcome::Confirmed | Outcome::Reconciled
                                        )
                                })
                                .is_some_and(|o| o.action == Action::Collect))
            }
            Action::Collect => p.collect,
            Action::Makeup => {
                p.makeup
                    && c.target == s.yesterday()
                    && s.cards.is_some_and(|n| n > p.keep_cards)
                    && self.spent(c.action) == 0
            }
            Action::Redeem => {
                s.cycle.is_some()
                    && s.independent_tiers.contains(&c.target)
                    && p.tiers.contains(&c.target)
            }
            Action::Draw | Action::EventDraw => {
                let (limit, reserve, count, budget) = if c.action == Action::Draw {
                    (p.draws, p.keep_chances, s.chances, &self.regular_budget)
                } else {
                    if p.event != s.event {
                        return false;
                    }
                    (
                        p.event_draws,
                        p.keep_event_chances,
                        s.event_chances,
                        &self.event_budget,
                    )
                };
                count.unwrap_or_default() > reserve
                    && budget.as_ref().is_some_and(|(day, n)| {
                        *day == local_day(now) && self.spent(c.action) < limit.min(*n)
                    })
            }
            Action::EventClaim => p.event == s.event && p.event_tasks.contains(&c.target),
        })
    }

    pub fn observe(&mut self, s: Snapshot) {
        self.adopted = s.buddy == Some(true) || self.adopted();
        if self.adopted && (self.policy.auto_adopt || self.policy.adoption_agreement_confirmed) {
            self.policy.auto_adopt = false;
            self.policy.adoption_agreement_confirmed = false;
            self.revision = self.revision.saturating_add(1);
        } else if self.policy.adoption_agreement_confirmed {
            // Drop pre-upgrade declarations without sending them upstream.
            self.policy.adoption_agreement_confirmed = false;
            self.revision = self.revision.saturating_add(1);
        }
        let day = local_day(s.at);
        for (budget, n, reserve) in [
            (
                &mut self.regular_budget,
                s.chances,
                self.policy.keep_chances,
            ),
            (
                &mut self.event_budget,
                s.event_chances,
                self.policy.keep_event_chances,
            ),
        ] {
            if let Some(n) = n {
                if budget.as_ref().is_none_or(|(d, _)| d != &day) {
                    *budget = Some((day.clone(), n.saturating_sub(reserve)))
                }
            }
        }
        for op in self
            .history
            .iter_mut()
            .filter(|op| op.outcome == Outcome::Pending)
        {
            // A crash before the adoption dispatch fence cannot have submitted
            // /first. Read back consent without ever replaying the agreement.
            if op.action == Action::Adopt
                && op.reason == "agreement_pending"
                && s.buddy != Some(true)
            {
                op.outcome = Outcome::Rejected;
                op.reason = "agreement_unverified".into();
                continue;
            }
            let matched = match op.action {
                Action::Accept if op.target == FIRST_BUDDY_TASK => {
                    s.buddy == Some(true)
                        || s.first_task().is_some_and(|t| {
                            matches!(
                                t.state.as_str(),
                                "accepted" | "in_progress" | "completed" | "claimed"
                            )
                        })
                }
                Action::Accept | Action::Claim | Action::EventClaim => {
                    let event = op.action == Action::EventClaim;
                    let list = if event { &s.event_tasks } else { &s.tasks };
                    list.iter().any(|t| {
                        t.code == op.target
                            && (if event {
                                s.event.as_deref()
                            } else {
                                t.cycle.as_deref()
                            })
                            .unwrap_or_default()
                                == op.scope
                            && (t.state == "claimed"
                                || (op.action == Action::Accept
                                    && matches!(t.state.as_str(), "accepted" | "completed")))
                    })
                }
                Action::Redeem => {
                    s.cycle.as_deref() == Some(&op.scope)
                        && s.tiers.iter().any(|(tier, state)| {
                            tier == &op.target && matches!(state.as_str(), "redeemed" | "claimed")
                        })
                }
                Action::Adopt => s.buddy == Some(true),
                Action::Makeup => s.days.iter().any(|(date, n)| date == &op.target && *n > 0),
                Action::Depart => {
                    s.trip.is_some() && matches!(s.travel.as_deref(), Some("traveling" | "arrived"))
                }
                // A different trip or a reduced chance balance cannot prove receipt.
                _ => false,
            };
            if matched {
                op.outcome = Outcome::Reconciled;
                op.reason = "observed".into();
                if op.action == Action::Depart {
                    self.departed = true
                }
                if matches!(
                    op.action,
                    Action::Adopt | Action::Claim | Action::EventClaim | Action::Redeem
                ) {
                    self.quota_pending = true;
                    self.quota_attempts = 0;
                    self.quota_at = s.at
                }
            }
        }
        self.next_at = s.at + 1_800_000;
        if s.travel.as_deref() == Some("traveling") && self.policy.collect {
            if let Some(at) = s.arrival.filter(|at| *at > s.at) {
                self.next_at = if self.policy.daily
                    || !self.policy.accept.is_empty()
                    || !self.policy.claim.is_empty()
                    || self.policy.makeup
                    || !self.policy.tiers.is_empty()
                    || self.policy.draws > 0
                    || self.policy.event.is_some()
                {
                    self.next_at.min(at)
                } else {
                    at.min(s.at + 86_400_000)
                };
            }
        }
        self.last_error = None;
        // A delayed or inconsistent balance must not authorize another draw.
        for (action, count, limit) in [
            (Action::Draw, s.chances, &mut self.policy.draws),
            (
                Action::EventDraw,
                s.event_chances,
                &mut self.policy.event_draws,
            ),
        ] {
            let Some(count) = count else { continue };
            if *limit == 0 {
                continue;
            }
            if let Some(last) = self.history.iter().rev().find(|o| {
                o.action == action
                    && local_day(o.at) == day
                    && o.outcome == Outcome::Confirmed
                    && (action == Action::Draw || Some(&o.scope) == s.event.as_ref())
            }) {
                if last.award.as_ref().and_then(|a| a.balance) != Some(count) {
                    *limit = 0;
                    self.revision = self.revision.saturating_add(1);
                    self.last_error = Some("balance_not_decreased".into());
                }
            }
        }
        self.refresh_due = false;
        self.snapshot = s;
        self.version = self.version.saturating_add(1);
    }
    pub fn reserve(
        &mut self,
        c: Choice,
        id: String,
        automatic: bool,
        now: i64,
    ) -> Option<Operation> {
        if !self.choices(now).contains(&c)
            || (automatic && self.automatic(now).as_ref() != Some(&c))
        {
            return None;
        }
        if self.history.len() >= 256 {
            let i = self.history.iter().position(|o| {
                o.outcome != Outcome::Pending && now.saturating_sub(o.at) > 86_400_000
            })?;
            self.history.remove(i);
        }
        let op = Operation {
            id,
            scope: self.snapshot.scope(&c),
            target: c.target,
            action: c.action,
            at: now,
            automatic,
            outcome: Outcome::Pending,
            reason: if c.requires_agreement {
                "agreement_pending"
            } else {
                "uncertain"
            }
            .into(),
            agreement_version: c.requires_agreement.then(|| FIRST_BUDDY_TERMS.into()),
            award: None,
        };
        self.history.push(op.clone());
        self.version = self.version.saturating_add(1);
        self.next_at = now + 300_000;
        Some(op)
    }
}
