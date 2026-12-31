//! 服务异常通知：渠道设置、与首页同口径的判断，以及去重和恢复规则。
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::domain::health::{ProbeFailureReason, ProviderHealthStatus, ProviderProbeSupport};
use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::providers::registry::{family_by_id, profile_by_id};
use crate::domain::usage::traffic::{FailureReason, StreakReason};

const FILE_NAME: &str = "service-alerts.json";
const MAX_URL_CHARS: usize = 2048;
const MAX_NAME_CHARS: usize = 60;
const MAX_LISTED_SERVICES: usize = 5;
/// 同一条消息连续发送失败这么多次后不再重试。
const MAX_FAILED_SENDS: u8 = 6;
/// 刚恢复又坏的服务，要等这么久仍然坏着才再次通知。
const SETTLE_MS: u128 = 60 * 60 * 1_000;
/// 异常看不到了又没有恢复证据时，最多再等这么久。
const UNSEEN_MS: u128 = 24 * 60 * 60 * 1_000;
/// 异常一直在时隔这么久才更新一次时间，免得每次检查都写盘。
const SEEN_STEP_MS: u128 = 60 * 60 * 1_000;

pub fn service_alerts_path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE_NAME)
}

/// Addresses and tokens are secrets: `Debug` and the API only show a mask.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AlertChannel {
    Bark {
        url: String,
    },
    Telegram {
        token: String,
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    Feishu {
        url: String,
    },
    Wecom {
        url: String,
    },
    Dingtalk {
        url: String,
    },
    Webhook {
        url: String,
    },
}

impl std::fmt::Debug for AlertChannel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("AlertChannel")
            .field(&self.kind())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlertChannelView {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub host: String,
    pub tail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidAlertChannel;

impl AlertChannel {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Bark { .. } => "bark",
            Self::Telegram { .. } => "telegram",
            Self::Feishu { .. } => "feishu",
            Self::Wecom { .. } => "wecom",
            Self::Dingtalk { .. } => "dingtalk",
            Self::Webhook { .. } => "webhook",
        }
    }

    pub fn normalized(self) -> Result<Self, InvalidAlertChannel> {
        Ok(match self {
            Self::Bark { url } => {
                // The App copies an example with message text after the key.
                let mut url = parse_url(&url)?;
                let key = url
                    .path_segments()
                    .and_then(|mut parts| parts.next())
                    .filter(|key| !key.is_empty() && *key != "push")
                    .ok_or(InvalidAlertChannel)?
                    .to_string();
                url.set_path(&key);
                url.set_query(None);
                Self::Bark { url: url.into() }
            }
            Self::Telegram { token, chat_id } => {
                let (token, chat_id) = (token.trim(), chat_id.trim());
                let word = |value: &str| {
                    !value.is_empty()
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                };
                let digits =
                    |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
                let token_ok = token.len() <= 256
                    && token
                        .split_once(':')
                        .is_some_and(|(id, key)| digits(id) && word(&key.replace('-', "_")));
                let chat_ok = chat_id.len() <= 64
                    && match chat_id.strip_prefix('@') {
                        Some(name) => word(name),
                        None => digits(chat_id.strip_prefix('-').unwrap_or(chat_id)),
                    };
                if !token_ok || !chat_ok {
                    return Err(InvalidAlertChannel);
                }
                Self::Telegram {
                    token: token.to_string(),
                    chat_id: chat_id.to_string(),
                }
            }
            Self::Feishu { url } => Self::Feishu {
                url: parse_url(&url)?.into(),
            },
            Self::Wecom { url } => Self::Wecom {
                url: parse_url(&url)?.into(),
            },
            Self::Dingtalk { url } => Self::Dingtalk {
                url: parse_url(&url)?.into(),
            },
            Self::Webhook { url } => Self::Webhook {
                url: parse_url(&url)?.into(),
            },
        })
    }

    pub fn view(&self) -> AlertChannelView {
        let (host, secret) = match self {
            Self::Telegram { token, .. } => ("api.telegram.org".to_string(), token.clone()),
            Self::Bark { url }
            | Self::Feishu { url }
            | Self::Wecom { url }
            | Self::Dingtalk { url }
            | Self::Webhook { url } => match Url::parse(url) {
                Ok(url) => (
                    match (url.host_str(), url.port()) {
                        (Some(host), Some(port)) => format!("{host}:{port}"),
                        (host, _) => host.unwrap_or_default().to_string(),
                    },
                    url[url::Position::BeforePath..].to_string(),
                ),
                Err(_) => Default::default(),
            },
        };
        // A short secret would be mostly revealed by its last characters.
        let chars = secret.chars().collect::<Vec<_>>();
        let tail = if chars.len() >= 12 {
            chars[chars.len() - 4..].iter().collect()
        } else {
            String::new()
        };
        AlertChannelView {
            kind: self.kind(),
            host,
            tail,
        }
    }
}

fn parse_url(value: &str) -> Result<Url, InvalidAlertChannel> {
    let value = value.trim();
    if value.chars().count() > MAX_URL_CHARS || value.chars().any(char::is_control) {
        return Err(InvalidAlertChannel);
    }
    let mut url = Url::parse(value).map_err(|_| InvalidAlertChannel)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(InvalidAlertChannel);
    }
    url.set_fragment(None);
    Ok(url)
}

/// Why a message was not delivered. It carries no address and no response text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", content = "status", rename_all = "snake_case")]
pub enum AlertSendError {
    Address,
    Rejected,
    Keyword,
    Unreachable,
    Timeout,
    Status(u16),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertFailure {
    pub at_ms: u128,
    pub error: AlertSendError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TroubleReason {
    Login,
    Auth,
    Quota,
    RateLimit,
    Timeout,
    Network,
    Upstream,
    Local,
    Probe,
    Unknown,
}

impl From<StreakReason> for TroubleReason {
    fn from(reason: StreakReason) -> Self {
        match reason {
            StreakReason::Service(reason) => reason.into(),
            StreakReason::Unknown => Self::Unknown,
        }
    }
}

impl From<FailureReason> for TroubleReason {
    fn from(reason: FailureReason) -> Self {
        match reason {
            FailureReason::Auth => Self::Auth,
            FailureReason::Quota => Self::Quota,
            FailureReason::RateLimit => Self::RateLimit,
            FailureReason::Timeout => Self::Timeout,
            FailureReason::Network => Self::Network,
            FailureReason::Upstream | FailureReason::Response => Self::Upstream,
            FailureReason::Local => Self::Local,
        }
    }
}

impl From<ProbeFailureReason> for TroubleReason {
    fn from(reason: ProbeFailureReason) -> Self {
        match reason {
            ProbeFailureReason::Service(reason) => reason.into(),
            _ => Self::Probe,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "StoredTrouble", from = "StoredTrouble")]
pub struct Trouble {
    pub reason: TroubleReason,
    /// The interface that broke. A login problem belongs to the whole service.
    pub app: Option<AppKind>,
    pub since_ms: u128,
}

// Older clients discard the entire settings file on an unknown enum value.
// They can ignore the additional flag and still track the same outage.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredTrouble {
    reason: TroubleReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<AppKind>,
    since_ms: u128,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unknown_request: bool,
}

impl From<Trouble> for StoredTrouble {
    fn from(t: Trouble) -> Self {
        let unknown_request = t.reason == TroubleReason::Unknown;
        Self {
            reason: if unknown_request {
                TroubleReason::Probe
            } else {
                t.reason
            },
            app: t.app,
            since_ms: t.since_ms,
            unknown_request,
        }
    }
}

impl From<StoredTrouble> for Trouble {
    fn from(t: StoredTrouble) -> Self {
        Self {
            reason: if t.unknown_request {
                TroubleReason::Unknown
            } else {
                t.reason
            },
            app: t.app,
            since_ms: t.since_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServiceProbe {
    pub app: AppKind,
    pub status: ProviderHealthStatus,
    pub support: ProviderProbeSupport,
    pub confirmation_pending: bool,
    pub reason: TroubleReason,
    pub checked_at_ms: u128,
}

/// What the home page knows about one service.
#[derive(Debug, Clone)]
pub struct ServiceStatus {
    pub id: String,
    pub name: String,
    pub family_id: String,
    pub enabled_apps: Vec<AppKind>,
    /// `None` when no enabled interface uses a saved account.
    pub requires_login: Option<bool>,
    pub failing: Vec<Trouble>,
    pub probe: Option<ServiceProbe>,
    /// Latest successful request or probe of each interface.
    pub last_good_ms: BTreeMap<AppKind, u128>,
}

impl ServiceStatus {
    /// Same rules as `serviceTrouble.ts`; both read
    /// `assets/contract/service-trouble-cases.json`.
    pub fn troubles(&self, now_ms: u128) -> Vec<Trouble> {
        let excluded = family_by_id(&self.family_id)
            .and_then(|family| profile_by_id(family.credential_profile_id.as_str()))
            .and_then(|profile| profile.compatibility_provider_type)
            .is_some_and(|kind: ProviderType| kind.is_retired() || kind.is_archived());
        if excluded {
            return Vec::new();
        }
        if self.requires_login == Some(true) {
            return vec![Trouble {
                reason: TroubleReason::Login,
                app: None,
                since_ms: now_ms,
            }];
        }
        let mut troubles = self
            .failing
            .iter()
            .filter(|failure| {
                failure
                    .app
                    .is_some_and(|app| self.enabled_apps.contains(&app))
            })
            .copied()
            .collect::<Vec<_>>();
        troubles.sort_by_key(|failure| failure.since_ms);
        if let Some(probe) = self.probe.as_ref().filter(|probe| {
            probe.status == ProviderHealthStatus::Unhealthy
                && !probe.confirmation_pending
                && probe.support != ProviderProbeSupport::Unsupported
        }) {
            troubles.push(Trouble {
                reason: probe.reason,
                app: Some(probe.app),
                since_ms: probe.checked_at_ms,
            });
        }
        troubles
    }

    /// 失败记录过期、服务停用都不算恢复，要有之后的成功或重新登录。
    fn recovered_from(&self, trouble: &Trouble) -> bool {
        match trouble.app {
            None => self.requires_login == Some(false),
            Some(app) => self
                .last_good_ms
                .get(&app)
                .is_some_and(|good| *good > trouble.since_ms),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    /// 还没成功通知。
    Pending,
    /// 已通知停了，仍在异常。
    Notified,
    /// 已恢复，恢复消息还没发出去。
    Recovering,
    /// 恢复消息已发出或放弃，记下时间防止反复打扰。
    Settled(u128),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Outage {
    since_ms: u128,
    trouble: Trouble,
    /// 最近一次看到异常的时间，最多滞后 [`SEEN_STEP_MS`]。
    last_seen_ms: u128,
    phase: Phase,
    failed_sends: u8,
}

impl Outage {
    fn new(trouble: Trouble, now_ms: u128) -> Self {
        Self {
            since_ms: trouble.since_ms,
            trouble,
            last_seen_ms: now_ms,
            phase: Phase::Pending,
            failed_sends: 0,
        }
    }

    /// The reason can change while a service stays broken; recovery is judged
    /// against the latest one.
    fn refresh(&mut self, mut trouble: Trouble, now_ms: u128) {
        if trouble.reason == TroubleReason::Login && self.trouble.reason == TroubleReason::Login {
            trouble.since_ms = self.trouble.since_ms;
        }
        self.trouble = trouble;
        if now_ms.saturating_sub(self.last_seen_ms) >= SEEN_STEP_MS {
            self.last_seen_ms = now_ms;
        }
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.failed_sends = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertEvent {
    Down,
    Recovered,
    Test,
}

impl AlertEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Down => "service.down",
            Self::Recovered => "service.recovered",
            Self::Test => "test",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertService {
    pub id: String,
    pub name: String,
    pub reason: TroubleReason,
    pub since_ms: u128,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceAlertStore {
    channel: Option<AlertChannel>,
    notify_quota: bool,
    last_sent_at_ms: Option<u128>,
    last_failure: Option<AlertFailure>,
    outages: BTreeMap<String, Outage>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceAlertView {
    pub channel: Option<AlertChannelView>,
    pub notify_quota: bool,
    pub last_sent_at_ms: Option<u128>,
    pub last_failure: Option<AlertFailure>,
}

impl ServiceAlertStore {
    pub fn load(config_dir: &Path) -> anyhow::Result<Self> {
        let content = match std::fs::read(service_alerts_path(config_dir)) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error).context("read service alert settings"),
        };
        // A parse error can quote the address, so it is not passed on.
        serde_json::from_slice(&content)
            .map_err(|_| anyhow::anyhow!("service alert settings are not valid"))
    }

    /// 通知设置读不出来不该拦住 Client 启动，按没设置处理，文件原样留着。
    pub fn load_or_unset(config_dir: &Path) -> Self {
        Self::load(config_dir).unwrap_or_else(|error| {
            tracing::warn!(%error, "service alerts are off until they are set again");
            Self::default()
        })
    }

    /// Turning alerts off deletes the saved address with the file.
    pub fn save(&self, config_dir: &Path) -> anyhow::Result<()> {
        let path = service_alerts_path(config_dir);
        if self.channel.is_some() {
            return crate::infra::storage::write_json_pretty(&path, self)
                .context("write service alert settings");
        }
        match std::fs::remove_file(&path) {
            Ok(()) => crate::infra::storage::sync_directory(config_dir),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("remove service alert settings"),
        }
    }

    pub fn channel(&self) -> Option<&AlertChannel> {
        self.channel.as_ref()
    }

    pub fn view(&self) -> ServiceAlertView {
        ServiceAlertView {
            channel: self.channel.as_ref().map(AlertChannel::view),
            notify_quota: self.notify_quota,
            last_sent_at_ms: self.last_sent_at_ms,
            last_failure: self.last_failure.clone(),
        }
    }

    /// `None` keeps the saved channel.
    pub fn configure(
        &mut self,
        channel: Option<AlertChannel>,
        notify_quota: bool,
    ) -> Result<(), InvalidAlertChannel> {
        if let Some(channel) = channel {
            let channel = channel.normalized()?;
            if self.channel.as_ref() != Some(&channel) {
                self.channel = Some(channel);
                self.last_sent_at_ms = None;
                self.last_failure = None;
                for outage in self.outages.values_mut() {
                    outage.failed_sends = 0;
                }
            }
        } else if self.channel.is_none() {
            return Err(InvalidAlertChannel);
        }
        self.notify_quota = notify_quota;
        Ok(())
    }

    fn sendable(&self, trouble: &Trouble) -> bool {
        match trouble.reason {
            TroubleReason::RateLimit => false,
            TroubleReason::Quota => self.notify_quota,
            _ => true,
        }
    }

    /// 记下这次检查看到的状态，返回现在该发的消息。发送结果由 [`Self::record`] 写回。
    pub fn observe(
        &mut self,
        services: &[ServiceStatus],
        now_ms: u128,
    ) -> Vec<(AlertEvent, Vec<AlertService>)> {
        let present = services
            .iter()
            .filter(|service| !service.enabled_apps.is_empty())
            .map(|service| service.id.as_str())
            .collect::<BTreeSet<_>>();
        self.outages.retain(|id, _| present.contains(id.as_str()));
        let (mut down, mut recovered) = (Vec::new(), Vec::new());
        for service in services {
            if service.enabled_apps.is_empty() {
                continue;
            }
            let troubles = service.troubles(now_ms);
            let sendable = troubles.iter().find(|item| self.sendable(item)).copied();
            let current = sendable.or(troubles.first().copied());
            let outage = match (self.outages.get_mut(&service.id), sendable) {
                (Some(outage), _) => outage,
                (None, Some(trouble)) => self
                    .outages
                    .entry(service.id.clone())
                    .or_insert(Outage::new(trouble, now_ms)),
                (None, None) => continue,
            };
            let mut remove = false;
            match (outage.phase, current) {
                (Phase::Pending, _) => match sendable {
                    Some(trouble) => outage.refresh(trouble, now_ms),
                    None => remove = true,
                },
                (Phase::Notified, Some(trouble)) => outage.refresh(trouble, now_ms),
                (Phase::Notified, None) => {
                    if service.recovered_from(&outage.trouble) {
                        outage.enter(Phase::Recovering);
                    } else {
                        // A probe can be missing for a while after a restart, an
                        // upgrade or a new key; that alone says nothing.
                        remove = now_ms.saturating_sub(outage.last_seen_ms) >= UNSEEN_MS;
                    }
                }
                (Phase::Recovering, Some(trouble)) => {
                    outage.refresh(trouble, now_ms);
                    outage.enter(Phase::Notified);
                }
                (Phase::Recovering, None) => {}
                (Phase::Settled(at), _) => {
                    if now_ms.saturating_sub(at) >= SETTLE_MS {
                        match sendable {
                            Some(trouble) => *outage = Outage::new(trouble, now_ms),
                            None => remove = true,
                        }
                    }
                }
            }
            if remove {
                self.outages.remove(&service.id);
                continue;
            }
            let due = match outage.phase {
                Phase::Pending => &mut down,
                Phase::Recovering => &mut recovered,
                Phase::Notified | Phase::Settled(_) => continue,
            };
            if outage.failed_sends < MAX_FAILED_SENDS {
                due.push(AlertService {
                    id: service.id.clone(),
                    name: service_name(&service.name),
                    reason: outage.trouble.reason,
                    since_ms: outage.since_ms,
                });
            }
        }
        [(AlertEvent::Down, down), (AlertEvent::Recovered, recovered)]
            .into_iter()
            .filter(|(_, services)| !services.is_empty())
            .collect()
    }

    /// The channel may have been replaced or removed while a message was on
    /// its way; that result says nothing about the current one.
    pub fn record(
        &mut self,
        channel: &AlertChannel,
        message: &AlertMessage,
        result: Result<(), AlertSendError>,
        now_ms: u128,
    ) {
        if self.channel.as_ref() != Some(channel) {
            return;
        }
        match result {
            Ok(()) => {
                self.last_sent_at_ms = Some(now_ms);
                self.last_failure = None;
            }
            Err(error) => {
                self.last_failure = Some(AlertFailure {
                    at_ms: now_ms,
                    error,
                })
            }
        }
        for service in &message.services {
            let Some(outage) = self.outages.get_mut(&service.id) else {
                continue;
            };
            if result.is_err() {
                outage.failed_sends = outage.failed_sends.saturating_add(1);
            }
            match (message.event, outage.phase) {
                (AlertEvent::Down, Phase::Pending) if result.is_ok() => {
                    outage.enter(Phase::Notified)
                }
                (AlertEvent::Recovered, Phase::Recovering)
                    if result.is_ok() || outage.failed_sends >= MAX_FAILED_SENDS =>
                {
                    outage.enter(Phase::Settled(now_ms))
                }
                _ => {}
            }
        }
    }
}

fn service_name(name: &str) -> String {
    let name = name
        .split(|character: char| character.is_control() || character.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    name.chars().take(MAX_NAME_CHARS).collect()
}

#[derive(Debug, Clone)]
pub struct AlertMessage {
    pub event: AlertEvent,
    pub title: String,
    pub body: String,
    /// Client 的公网网址。
    pub url: Option<String>,
    pub services: Vec<AlertService>,
    pub sent_at_ms: u128,
}

impl AlertMessage {
    pub fn new(
        event: AlertEvent,
        services: Vec<AlertService>,
        language: &str,
        url: Option<String>,
        now_ms: u128,
    ) -> Self {
        let words = Words::for_language(language);
        let count = services.len().to_string();
        let title = match (event, services.as_slice()) {
            (AlertEvent::Test, _) => words.test_title.to_string(),
            (AlertEvent::Down, [one]) => words.down_one.replace("{}", &one.name),
            (AlertEvent::Down, _) => words.down_many.replace("{}", &count),
            (AlertEvent::Recovered, [one]) => words.back_one.replace("{}", &one.name),
            (AlertEvent::Recovered, _) => words.back_many.replace("{}", &count),
        };
        let mut lines = services
            .iter()
            .take(MAX_LISTED_SERVICES)
            .map(|service| {
                let state = match event {
                    AlertEvent::Recovered => words.back,
                    _ => words.reason(service.reason),
                };
                let time = if event == AlertEvent::Recovered {
                    words.stopped_at
                } else {
                    words.since
                }
                .replace("{}", &local_time(service.since_ms));
                format!("{}{}{state}{time}", service.name, words.colon)
            })
            .collect::<Vec<_>>();
        if services.len() > MAX_LISTED_SERVICES {
            lines.push(
                words
                    .more
                    .replace("{}", &(services.len() - MAX_LISTED_SERVICES).to_string()),
            );
        }
        if event == AlertEvent::Test {
            lines.push(words.test_body.to_string());
        }
        Self {
            event,
            title,
            body: lines.join("\n"),
            url,
            services,
            sent_at_ms: now_ms,
        }
    }

    /// For chats that only take one piece of text.
    pub fn plain_text(&self) -> String {
        let mut text = format!("{}\n{}", self.title, self.body);
        if let Some(url) = &self.url {
            text.push('\n');
            text.push_str(url);
        }
        text
    }
}

fn local_time(at_ms: u128) -> String {
    use chrono::TimeZone;
    i64::try_from(at_ms)
        .ok()
        .and_then(|at| chrono::Local.timestamp_millis_opt(at).single())
        .map(|time| time.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

struct Words {
    colon: &'static str,
    down_one: &'static str,
    down_many: &'static str,
    back_one: &'static str,
    back_many: &'static str,
    back: &'static str,
    since: &'static str,
    stopped_at: &'static str,
    more: &'static str,
    test_title: &'static str,
    test_body: &'static str,
    /// Login, Auth, Quota, RateLimit, Timeout, Network, Upstream, Local, Probe, Unknown.
    reasons: [&'static str; 10],
}

impl Words {
    fn for_language(language: &str) -> &'static Self {
        match language {
            "en" => &EN,
            "ja" => &JA,
            "zh-TW" => &ZH_TW,
            _ => &ZH,
        }
    }

    fn reason(&self, reason: TroubleReason) -> &'static str {
        self.reasons[reason as usize]
    }
}

const ZH: Words = Words {
    colon: "：",
    down_one: "TokenSwitch：「{}」停了",
    down_many: "TokenSwitch：{} 个服务停了",
    back_one: "TokenSwitch：「{}」恢复了",
    back_many: "TokenSwitch：{} 个服务恢复了",
    back: "已恢复",
    since: "（{} 起）",
    stopped_at: "（{} 停的）",
    more: "另有 {} 个",
    test_title: "TokenSwitch：测试消息",
    test_body: "收到这条，就说明通知设好了。",
    reasons: [
        "登录已失效，需要重新登录",
        "密钥或登录被拒绝",
        "额度用完",
        "请求太频繁",
        "超时",
        "网络连不上",
        "对方服务出错",
        "本机账号不可用",
        "检测没通过",
        "请求失败，原因不明",
    ],
};

const ZH_TW: Words = Words {
    colon: "：",
    down_one: "TokenSwitch：「{}」停了",
    down_many: "TokenSwitch：{} 個服務停了",
    back_one: "TokenSwitch：「{}」恢復了",
    back_many: "TokenSwitch：{} 個服務恢復了",
    back: "已恢復",
    since: "（{} 起）",
    stopped_at: "（{} 停的）",
    more: "另有 {} 個",
    test_title: "TokenSwitch：測試訊息",
    test_body: "收到這則，就表示通知設好了。",
    reasons: [
        "登入已失效，需要重新登入",
        "金鑰或登入被拒絕",
        "額度用完",
        "請求太頻繁",
        "逾時",
        "網路連不上",
        "對方服務出錯",
        "本機帳號不可用",
        "檢測沒通過",
        "請求失敗，原因不明",
    ],
};

const EN: Words = Words {
    colon: ": ",
    down_one: "TokenSwitch: \"{}\" is down",
    down_many: "TokenSwitch: {} services are down",
    back_one: "TokenSwitch: \"{}\" is back",
    back_many: "TokenSwitch: {} services are back",
    back: "working again",
    since: " (since {})",
    stopped_at: " (down since {})",
    more: "{} more",
    test_title: "TokenSwitch: test message",
    test_body: "If you can read this, alerts are set up.",
    reasons: [
        "login expired, sign in again",
        "key or login rejected",
        "quota used up",
        "too many requests",
        "timed out",
        "network unreachable",
        "the other side returned errors",
        "local account unavailable",
        "check failed",
        "requests failed for an unknown reason",
    ],
};

const JA: Words = Words {
    colon: "：",
    down_one: "TokenSwitch：「{}」が停止しました",
    down_many: "TokenSwitch：{} 件のサービスが停止しました",
    back_one: "TokenSwitch：「{}」が復旧しました",
    back_many: "TokenSwitch：{} 件のサービスが復旧しました",
    back: "復旧しました",
    since: "（{} から）",
    stopped_at: "（{} に停止）",
    more: "ほか {} 件",
    test_title: "TokenSwitch：テストメッセージ",
    test_body: "これが届いていれば、通知の設定は完了です。",
    reasons: [
        "ログインが切れました。再ログインが必要です",
        "キーまたはログインが拒否されました",
        "利用枠を使い切りました",
        "リクエストが多すぎます",
        "タイムアウトしました",
        "ネットワークに接続できません",
        "接続先でエラーが発生しました",
        "このサーバーのアカウントが使えません",
        "チェックに失敗しました",
        "リクエスト失敗（原因不明）",
    ],
};

#[cfg(test)]
#[path = "service_alerts_tests.rs"]
mod tests;
