use std::slice::from_ref;

use super::*;
use serde_json::{json, Value};

const MINUTE: u128 = 60_000;
const START: u128 = 1_800_000_000_000;

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let name = format!("service-alerts-{:016x}", rand::random::<u64>());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bark() -> AlertChannel {
    AlertChannel::Bark {
        url: "https://api.day.app/synthetickey0001/".into(),
    }
}

fn enabled(notify_quota: bool) -> ServiceAlertStore {
    let mut store = ServiceAlertStore::default();
    store.configure(Some(bark()), notify_quota).unwrap();
    store
}

fn service(id: &str) -> ServiceStatus {
    ServiceStatus {
        id: id.into(),
        name: format!("Service {id}"),
        family_id: "family.custom_http".into(),
        enabled_apps: vec![AppKind::Codex],
        requires_login: None,
        failing: Vec::new(),
        probe: None,
        last_good_ms: BTreeMap::new(),
    }
}

fn failing(id: &str, reason: TroubleReason, since_ms: u128) -> ServiceStatus {
    ServiceStatus {
        failing: vec![Trouble {
            reason,
            app: Some(AppKind::Codex),
            since_ms,
        }],
        ..service(id)
    }
}

fn worked_at(id: &str, at: u128) -> ServiceStatus {
    ServiceStatus {
        last_good_ms: BTreeMap::from([(AppKind::Codex, at)]),
        ..service(id)
    }
}

/// One check whose messages all get the same delivery result.
fn check(
    store: &mut ServiceAlertStore,
    services: &[ServiceStatus],
    now: u128,
    result: Result<(), AlertSendError>,
) -> Vec<(AlertEvent, Vec<String>)> {
    let due = store.observe(services, now);
    due.into_iter()
        .map(|(event, services)| {
            let ids = services.iter().map(|item| item.id.clone()).collect();
            let message = AlertMessage::new(event, services, "zh", None, now);
            let channel = store.channel().unwrap().clone();
            store.record(&channel, &message, result, now);
            (event, ids)
        })
        .collect()
}

fn down(id: &str) -> Vec<(AlertEvent, Vec<String>)> {
    vec![(AlertEvent::Down, vec![id.to_string()])]
}

fn back(id: &str) -> Vec<(AlertEvent, Vec<String>)> {
    vec![(AlertEvent::Recovered, vec![id.to_string()])]
}

#[test]
fn agrees_with_the_home_page_on_shared_cases() {
    let shared: Value = serde_json::from_str(include_str!(
        "../../../assets/contract/service-trouble-cases.json"
    ))
    .unwrap();
    for case in shared["cases"].as_array().unwrap() {
        let read = |value: &Value| -> u128 { value.as_u64().unwrap().into() };
        let status = ServiceStatus {
            id: "service".into(),
            name: "Service".into(),
            family_id: case["familyId"].as_str().unwrap().into(),
            enabled_apps: serde_json::from_value(case["enabledApps"].clone()).unwrap(),
            requires_login: case["requiresLogin"].as_bool(),
            failing: case["failing"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| Trouble {
                    reason: serde_json::from_value::<StreakReason>(item["reason"].clone())
                        .unwrap()
                        .into(),
                    app: serde_json::from_value(item["app"].clone()).unwrap(),
                    since_ms: read(&item["sinceMs"]),
                })
                .collect(),
            probe: case["health"].as_object().map(|health| ServiceProbe {
                app: serde_json::from_value(health["app"].clone()).unwrap(),
                status: serde_json::from_value(health["status"].clone()).unwrap(),
                support: serde_json::from_value(health["probe_support"].clone()).unwrap(),
                confirmation_pending: health["confirmation_pending"].as_bool().unwrap(),
                reason: serde_json::from_value::<Option<ProbeFailureReason>>(
                    health["failure_reason"].clone(),
                )
                .unwrap()
                .unwrap_or(ProbeFailureReason::Unknown)
                .into(),
                checked_at_ms: read(&health["checkedAtMs"]),
            }),
            last_good_ms: BTreeMap::new(),
        };
        let expected = &case["expected"];
        let troubles = status.troubles(START);
        assert_eq!(!troubles.is_empty(), expected["troubled"], "{case}");
        let first = troubles.first();
        assert_eq!(
            json!(first.map(|item| item.reason)),
            expected["reason"],
            "{case}"
        );
        if let Some(since) = expected["sinceMs"].as_u64() {
            assert_eq!(first.unwrap().since_ms, since.into(), "{case}");
        }
    }
}

#[test]
fn response_and_unknown_outages_keep_legacy_reasons_and_recover_once() {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum LegacyReason {
        Login,
        Auth,
        Quota,
        RateLimit,
        Timeout,
        Network,
        Upstream,
        Local,
        Probe,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyTrouble {
        reason: LegacyReason,
        app: Option<AppKind>,
        since_ms: u128,
    }
    #[derive(serde::Deserialize)]
    struct LegacyOutage {
        trouble: LegacyTrouble,
        phase: Phase,
    }
    #[derive(serde::Deserialize)]
    struct LegacyStore {
        channel: Option<AlertChannel>,
        outages: BTreeMap<String, LegacyOutage>,
    }
    for (reason, legacy) in [
        (TroubleReason::from(FailureReason::Response), "upstream"),
        (TroubleReason::Unknown, "probe"),
    ] {
        let broken = failing("a", reason, START);
        let mut store = enabled(true);
        let (event, services) = store.observe(from_ref(&broken), START).remove(0);
        let message = AlertMessage::new(event, services, "zh", None, START);
        assert_eq!(event, AlertEvent::Down);
        if reason == TroubleReason::Unknown {
            assert!(message.body.contains("原因不明"));
        }
        let channel = store.channel().unwrap().clone();
        store.record(&channel, &message, Ok(()), START);
        let mut file = serde_json::to_value(&store).unwrap();
        let trouble = &mut file["outages"]["a"]["trouble"];
        assert_eq!(trouble["reason"], legacy);
        let old: LegacyStore = serde_json::from_value(file.clone()).unwrap();
        assert_eq!(old.channel, store.channel);
        let outage = &old.outages["a"];
        assert_eq!(outage.phase, Phase::Notified);
        assert_eq!(outage.trouble.app, Some(AppKind::Codex));
        assert_eq!(outage.trouble.since_ms, START);
        assert!(matches!(
            (&outage.trouble.reason, legacy),
            (LegacyReason::Upstream, "upstream") | (LegacyReason::Probe, "probe")
        ));

        let mut restored: ServiceAlertStore = serde_json::from_value(file.clone()).unwrap();
        assert_eq!(store, restored);
        file["outages"]["a"]["trouble"]
            .as_object_mut()
            .unwrap()
            .remove("unknownRequest");
        let legacy_store: ServiceAlertStore = serde_json::from_value(file).unwrap();
        assert!(legacy_store.channel().is_some());
        assert_eq!(
            legacy_store.outages["a"].trouble.reason,
            if reason == TroubleReason::Unknown {
                TroubleReason::Probe
            } else {
                reason
            }
        );
        assert!(check(&mut restored, &[broken], START + MINUTE, Ok(())).is_empty());
        let good = worked_at("a", START + 2 * MINUTE);
        assert_eq!(
            check(&mut restored, from_ref(&good), START + 3 * MINUTE, Ok(())),
            back("a")
        );
        assert!(check(&mut restored, &[good], START + 4 * MINUTE, Ok(())).is_empty());
    }
}

#[test]
fn reports_an_outage_once_even_after_a_restart_and_then_its_recovery() {
    let mut store = enabled(false);
    let broken = failing("a", TroubleReason::Upstream, START);
    assert_eq!(
        check(&mut store, from_ref(&broken), START, Ok(())),
        down("a")
    );
    let dir = TestDir::new();
    store.save(&dir.0).unwrap();
    let mut store = ServiceAlertStore::load(&dir.0).unwrap();
    for minute in 1..=60 {
        assert!(check(
            &mut store,
            from_ref(&broken),
            START + minute * MINUTE,
            Ok(())
        )
        .is_empty());
    }
    // Another reason during the same outage is not a new outage.
    let changed = failing("a", TroubleReason::Timeout, START + 61 * MINUTE);
    assert!(check(&mut store, &[changed], START + 62 * MINUTE, Ok(())).is_empty());
    let fixed = worked_at("a", START + 63 * MINUTE);
    assert_eq!(
        check(&mut store, from_ref(&fixed), START + 64 * MINUTE, Ok(())),
        back("a")
    );
    assert!(check(&mut store, &[fixed], START + 65 * MINUTE, Ok(())).is_empty());
}

#[test]
fn login_and_probe_outages_recover_on_their_own_evidence() {
    let mut store = enabled(false);
    let expired = ServiceStatus {
        requires_login: Some(true),
        ..service("a")
    };
    let probe = |status, at| ServiceStatus {
        probe: Some(ServiceProbe {
            app: AppKind::Codex,
            status,
            support: ProviderProbeSupport::Supported,
            confirmation_pending: false,
            reason: TroubleReason::Probe,
            checked_at_ms: at,
        }),
        ..service("b")
    };
    let failed = probe(ProviderHealthStatus::Unhealthy, START);
    assert_eq!(
        check(&mut store, &[expired, failed], START, Ok(())),
        vec![(AlertEvent::Down, vec!["a".to_string(), "b".to_string()])]
    );
    let signed_in = ServiceStatus {
        requires_login: Some(false),
        ..service("a")
    };
    let passed = ServiceStatus {
        last_good_ms: BTreeMap::from([(AppKind::Codex, START + MINUTE)]),
        ..probe(ProviderHealthStatus::Healthy, START + MINUTE)
    };
    assert_eq!(
        check(&mut store, &[signed_in, passed], START + 5 * MINUTE, Ok(())),
        vec![(
            AlertEvent::Recovered,
            vec!["a".to_string(), "b".to_string()]
        )]
    );
}

#[test]
fn a_secondary_interface_recovers_once_and_can_alert_again() {
    let mut store = enabled(false);
    let mut status = failing("service", TroubleReason::Upstream, START);
    status.enabled_apps.push(AppKind::Claude);
    status.failing[0].app = Some(AppKind::Claude);
    status.last_good_ms.insert(AppKind::Codex, START + MINUTE);
    assert_eq!(
        check(&mut store, from_ref(&status), START + MINUTE, Ok(())),
        down("service")
    );
    // A rate limit cannot start an alert but can keep this outage open.
    status.failing[0].reason = TroubleReason::RateLimit;
    let at = START + 30 * MINUTE;
    assert!(check(&mut store, from_ref(&status), at, Ok(())).is_empty());
    status.failing.clear();
    status.last_good_ms.insert(AppKind::Claude, at);
    assert_eq!(
        check(&mut store, from_ref(&status), at, Ok(())),
        back("service")
    );
    assert!(check(&mut store, from_ref(&status), at + MINUTE, Ok(())).is_empty());
    status.failing.push(Trouble {
        reason: TroubleReason::Timeout,
        app: Some(AppKind::Claude),
        since_ms: at + SETTLE_MS,
    });
    assert_eq!(
        check(&mut store, &[status], at + SETTLE_MS, Ok(())),
        down("service")
    );
}

#[test]
fn silence_is_not_recovery() {
    let broken = |id| failing(id, TroubleReason::Upstream, START);
    let other_interface_works = ServiceStatus {
        enabled_apps: vec![AppKind::Codex, AppKind::Claude],
        last_good_ms: BTreeMap::from([(AppKind::Claude, START + MINUTE)]),
        ..service("a")
    };
    let unbound = service("a");
    let earlier_success = worked_at("a", START - MINUTE);
    let disabled = ServiceStatus {
        enabled_apps: Vec::new(),
        ..worked_at("a", START + MINUTE)
    };
    for (next, dropped) in [
        (vec![other_interface_works], false),
        (vec![unbound], false),
        (vec![earlier_success], false),
        (vec![disabled], true),
        (vec![], true),
    ] {
        let mut store = enabled(false);
        assert_eq!(check(&mut store, &[broken("a")], START, Ok(())), down("a"));
        assert!(check(&mut store, &next, START + 5 * MINUTE, Ok(())).is_empty());
        // A disabled or deleted service is forgotten at once; the others still
        // report their recovery when the evidence comes later.
        let late = worked_at("a", START + 6 * MINUTE);
        assert_eq!(
            check(&mut store, &[late], START + 10 * MINUTE, Ok(())),
            if dropped { vec![] } else { back("a") }
        );
    }
    let mut store = enabled(false);
    let mut signed_out = service("a");
    signed_out.requires_login = Some(true);
    assert_eq!(check(&mut store, &[signed_out], START, Ok(())), down("a"));
    assert!(check(&mut store, &[service("a")], START + MINUTE, Ok(())).is_empty());
}

#[test]
fn a_probe_out_of_sight_keeps_the_outage_open_for_a_day() {
    const HOUR: u128 = 60 * MINUTE;
    let probe = |status, confirmation_pending, at| ServiceStatus {
        probe: Some(ServiceProbe {
            app: AppKind::Codex,
            status,
            support: ProviderProbeSupport::Supported,
            confirmation_pending,
            reason: TroubleReason::Probe,
            checked_at_ms: at,
        }),
        ..service("a")
    };
    let failed = |at| probe(ProviderHealthStatus::Unhealthy, false, at);
    let reported = || {
        let mut store = enabled(false);
        assert_eq!(
            check(&mut store, &[failed(START)], START, Ok(())),
            down("a")
        );
        store
    };
    for hidden in [
        service("a"),
        probe(ProviderHealthStatus::Unknown, false, START),
        probe(ProviderHealthStatus::Unhealthy, true, START + MINUTE),
    ] {
        let hidden = from_ref(&hidden);
        // Works again: one recovery, also when the Client restarted meanwhile.
        let mut store = reported();
        assert!(check(&mut store, hidden, START + 5 * MINUTE, Ok(())).is_empty());
        let dir = TestDir::new();
        store.save(&dir.0).unwrap();
        let mut store = ServiceAlertStore::load(&dir.0).unwrap();
        let fixed = ServiceStatus {
            last_good_ms: BTreeMap::from([(AppKind::Codex, START + 3 * HOUR)]),
            ..probe(ProviderHealthStatus::Healthy, false, START + 3 * HOUR)
        };
        let now = START + 3 * HOUR + MINUTE;
        assert_eq!(check(&mut store, from_ref(&fixed), now, Ok(())), back("a"));
        assert!(check(&mut store, &[fixed], now + MINUTE, Ok(())).is_empty());

        // Still broken: the same outage, however long the probe was missing.
        let mut store = reported();
        for minutes in (5..=120).step_by(5) {
            assert!(check(&mut store, hidden, START + minutes * MINUTE, Ok(())).is_empty());
        }
        let seen = START + 3 * HOUR;
        assert!(check(&mut store, &[failed(seen)], seen, Ok(())).is_empty());

        // The day starts at the last sighting, not at the first one.
        assert!(check(&mut store, hidden, seen + 24 * HOUR - MINUTE, Ok(())).is_empty());
        assert!(!store.outages.is_empty());
        assert!(check(&mut store, hidden, seen + 24 * HOUR, Ok(())).is_empty());
        assert!(store.outages.is_empty());
        let later = seen + 24 * HOUR + 5 * MINUTE;
        assert_eq!(
            check(&mut store, &[failed(later)], later, Ok(())),
            down("a")
        );
    }
}

#[test]
fn a_lasting_outage_is_not_saved_on_every_check() {
    let mut store = enabled(false);
    let broken = failing("a", TroubleReason::Upstream, START);
    check(&mut store, from_ref(&broken), START, Ok(()));
    let saved = store.clone();
    check(&mut store, from_ref(&broken), START + 59 * MINUTE, Ok(()));
    assert_eq!(store, saved);
    check(&mut store, from_ref(&broken), START + 60 * MINUTE, Ok(()));
    assert_ne!(store, saved);
}

#[test]
fn a_flapping_service_waits_an_hour_before_the_next_message() {
    let mut store = enabled(false);
    let broken = |at| failing("a", TroubleReason::Network, at);
    check(&mut store, &[broken(START)], START, Ok(()));
    let settled = START + 10 * MINUTE;
    let fixed = worked_at("a", settled);
    assert_eq!(
        check(&mut store, from_ref(&fixed), settled, Ok(())),
        back("a")
    );
    let again = settled + 5 * MINUTE;
    assert!(check(&mut store, &[broken(again)], again, Ok(())).is_empty());
    assert!(check(&mut store, &[broken(again)], settled + 59 * MINUTE, Ok(())).is_empty());
    assert_eq!(
        check(&mut store, &[broken(again)], settled + 60 * MINUTE, Ok(())),
        down("a")
    );

    // Fixed again within the hour: nothing was sent, so nothing is taken back.
    let mut store = enabled(false);
    check(&mut store, &[broken(START)], START, Ok(()));
    check(&mut store, from_ref(&fixed), settled, Ok(()));
    check(&mut store, &[broken(again)], again, Ok(()));
    let fixed = worked_at("a", settled + 61 * MINUTE);
    assert!(check(&mut store, &[fixed], settled + 61 * MINUTE, Ok(())).is_empty());
    assert!(store.outages.is_empty());
}

#[test]
fn rate_limits_are_never_sent_and_quota_only_on_request() {
    let services = [
        failing("limited", TroubleReason::RateLimit, START),
        failing("quota", TroubleReason::Quota, START),
    ];
    let mut store = enabled(false);
    assert!(check(&mut store, &services, START, Ok(())).is_empty());
    assert!(store.outages.is_empty());
    let mut store = enabled(true);
    assert_eq!(check(&mut store, &services, START, Ok(())), down("quota"));

    // A reported outage that turns into a rate limit is still an outage.
    let mut store = enabled(false);
    let broken = failing("a", TroubleReason::Upstream, START);
    assert_eq!(check(&mut store, &[broken], START, Ok(())), down("a"));
    let limited = failing("a", TroubleReason::RateLimit, START + MINUTE);
    assert!(check(&mut store, &[limited], START + 2 * MINUTE, Ok(())).is_empty());
    let fixed = worked_at("a", START + 3 * MINUTE);
    assert_eq!(
        check(&mut store, &[fixed], START + 4 * MINUTE, Ok(())),
        back("a")
    );
}

#[test]
fn failed_deliveries_are_retried_six_times_and_do_not_block_others() {
    let mut store = enabled(false);
    let a = failing("a", TroubleReason::Auth, START);
    let failed = Err(AlertSendError::Unreachable);
    for minute in 0..6 {
        assert_eq!(
            check(&mut store, from_ref(&a), START + minute * MINUTE, failed),
            down("a")
        );
    }
    assert!(check(&mut store, from_ref(&a), START + 7 * MINUTE, failed).is_empty());
    assert_eq!(
        store.view().last_failure.unwrap(),
        AlertFailure {
            at_ms: START + 5 * MINUTE,
            error: AlertSendError::Unreachable
        }
    );
    let b = failing("b", TroubleReason::Auth, START);
    let both = [a.clone(), b];
    assert_eq!(
        check(&mut store, &both, START + 8 * MINUTE, Ok(())),
        down("b")
    );
    assert!(store.view().last_failure.is_none());
    // An outage nobody heard about has no recovery message.
    let fixed = worked_at("a", START + 9 * MINUTE);
    assert!(check(&mut store, &[fixed], START + 10 * MINUTE, Ok(())).is_empty());
    // A new address deserves the messages the old one never delivered.
    let mut store = enabled(false);
    for minute in 0..6 {
        check(&mut store, from_ref(&a), START + minute * MINUTE, failed);
    }
    store
        .configure(
            Some(AlertChannel::Webhook {
                url: "http://192.168.1.2:8080/hook".into(),
            }),
            false,
        )
        .unwrap();
    assert_eq!(
        check(&mut store, &[a], START + 9 * MINUTE, Ok(())),
        down("a")
    );
}

#[test]
fn a_recovery_message_is_retried_unless_the_service_breaks_again() {
    let failed = Err(AlertSendError::Timeout);
    let mut store = enabled(false);
    let broken = failing("a", TroubleReason::Auth, START);
    check(&mut store, from_ref(&broken), START, Ok(()));
    let fixed = worked_at("a", START + MINUTE);
    assert_eq!(
        check(&mut store, from_ref(&fixed), START + MINUTE, failed),
        back("a")
    );
    let again = failing("a", TroubleReason::Auth, START + 2 * MINUTE);
    assert!(check(&mut store, &[again], START + 2 * MINUTE, Ok(())).is_empty());
    let fixed = worked_at("a", START + 3 * MINUTE);
    for _ in 0..6 {
        assert_eq!(
            check(&mut store, from_ref(&fixed), START + 4 * MINUTE, failed),
            back("a")
        );
    }
    assert!(check(&mut store, &[fixed], START + 5 * MINUTE, Ok(())).is_empty());
}

#[test]
fn results_of_a_replaced_or_removed_channel_are_ignored() {
    let mut store = enabled(false);
    let services = [failing("a", TroubleReason::Auth, START)];
    let (event, due) = store.observe(&services, START).remove(0);
    let message = AlertMessage::new(event, due, "zh", None, START);
    let old = store.channel().unwrap().clone();
    store
        .configure(
            Some(AlertChannel::Telegram {
                token: "123:synthetic-token".into(),
                chat_id: "-1001".into(),
            }),
            false,
        )
        .unwrap();
    store.record(&old, &message, Ok(()), START);
    assert!(store.view().last_sent_at_ms.is_none());
    assert_eq!(
        check(&mut store, &services, START + MINUTE, Ok(())),
        down("a")
    );
    store = ServiceAlertStore::default();
    store.record(&old, &message, Err(AlertSendError::Address), START);
    assert_eq!(store, ServiceAlertStore::default());
}

#[test]
fn messages_merge_services_and_stay_free_of_private_details() {
    let services = (0..7)
        .map(|index| AlertService {
            id: format!("id-{index}"),
            name: service_name(&format!("Claude\r\n{index}")),
            reason: TroubleReason::Login,
            since_ms: START,
        })
        .collect::<Vec<_>>();
    let url = Some("https://demo.router.test".to_string());
    let one = AlertMessage::new(
        AlertEvent::Down,
        services[..1].to_vec(),
        "zh",
        url.clone(),
        START,
    );
    assert_eq!(one.title, "TokenSwitch：「Claude 0」停了");
    let time = local_time(START);
    assert_eq!(time.len(), "07-30 14:02".len());
    assert_eq!(
        one.body,
        format!("Claude 0：登录已失效，需要重新登录（{time} 起）")
    );
    assert!(one.plain_text().ends_with("\nhttps://demo.router.test"));
    let many = AlertMessage::new(AlertEvent::Down, services.clone(), "zh", None, START);
    assert_eq!(many.title, "TokenSwitch：7 个服务停了");
    assert_eq!(many.body.lines().count(), 6);
    assert!(many.body.ends_with("另有 2 个"));
    assert_eq!(many.services.len(), 7);
    let back = AlertMessage::new(
        AlertEvent::Recovered,
        services[..1].to_vec(),
        "zh",
        None,
        START,
    );
    assert_eq!(back.title, "TokenSwitch：「Claude 0」恢复了");
    assert_eq!(back.body, format!("Claude 0：已恢复（{time} 停的）"));
    for language in ["zh", "zh-TW", "en", "ja"] {
        for event in [AlertEvent::Down, AlertEvent::Recovered, AlertEvent::Test] {
            let message = AlertMessage::new(event, services.clone(), language, None, START);
            // DingTalk's keyword check needs the word in every message.
            assert!(message.title.starts_with("TokenSwitch"));
            assert!(!message.plain_text().contains("{}"));
        }
    }
    assert_eq!(service_name(&"长".repeat(80)).chars().count(), 60);
}

#[test]
fn addresses_are_checked_and_trimmed_to_what_is_needed() {
    let normalized = |channel: AlertChannel| channel.normalized();
    let url = |channel: Result<AlertChannel, InvalidAlertChannel>| match channel.unwrap() {
        AlertChannel::Bark { url } | AlertChannel::Webhook { url } => url,
        _ => unreachable!(),
    };
    for pasted in [
        "https://api.day.app/key123/这里改成你自己的推送内容",
        " https://api.day.app/key123/?group=a#top ",
        "https://api.day.app/key123",
    ] {
        assert_eq!(
            url(normalized(AlertChannel::Bark { url: pasted.into() })),
            "https://api.day.app/key123"
        );
    }
    for host in ["https://api.day.app/", "https://api.day.app/push"] {
        assert!(normalized(AlertChannel::Bark { url: host.into() }).is_err());
    }
    assert_eq!(
        url(normalized(AlertChannel::Webhook {
            url: "http://192.168.1.2:8080/hook?token=a".into()
        })),
        "http://192.168.1.2:8080/hook?token=a"
    );
    let long = format!("https://example.test/{}", "a".repeat(MAX_URL_CHARS));
    for bad in [
        "",
        "example.test",
        "ftp://example.test/a",
        "https://a.test/a\nb",
        &long,
    ] {
        assert!(normalized(AlertChannel::Webhook { url: bad.into() }).is_err());
        assert!(normalized(AlertChannel::Feishu { url: bad.into() }).is_err());
    }
    let telegram = |token: &str, chat_id: &str| {
        normalized(AlertChannel::Telegram {
            token: token.into(),
            chat_id: chat_id.into(),
        })
    };
    for chat in ["42", "-1001234", "@my_channel"] {
        assert!(telegram(" 123:AB-c_9 ", chat).is_ok(), "{chat}");
    }
    for (token, chat) in [
        ("123", "42"),
        ("abc:def", "42"),
        ("123:", "42"),
        ("123:a/b", "42"),
        ("123:a?b", "42"),
        ("123:abc", ""),
        ("123:abc", "name"),
        ("123:abc", "@"),
        ("123:abc", "-"),
    ] {
        assert!(telegram(token, chat).is_err(), "{token} {chat}");
    }
}

#[test]
fn only_a_mask_of_the_address_is_ever_shown() {
    let secret = "synthetic-secret-9f3c";
    for channel in [
        AlertChannel::Bark {
            url: format!("https://api.day.app/{secret}"),
        },
        AlertChannel::Telegram {
            token: format!("123456:{secret}"),
            chat_id: "-1001234567".into(),
        },
        AlertChannel::Dingtalk {
            url: format!("https://oapi.dingtalk.com/robot/send?access_token={secret}"),
        },
        AlertChannel::Webhook {
            url: format!("https://user:{secret}@hooks.test:8443/a/{secret}"),
        },
    ] {
        let mut store = ServiceAlertStore::default();
        store.configure(Some(channel), false).unwrap();
        let view = serde_json::to_string(&store.view()).unwrap();
        let debug = format!("{store:?}");
        for shown in [&view, &debug] {
            assert!(!shown.contains(secret), "{shown}");
            assert!(!shown.contains("1001234567"), "{shown}");
        }
        assert_eq!(store.view().channel.unwrap().tail, "9f3c");
    }
    let short = AlertChannel::Webhook {
        url: "http://nas.local/hook".into(),
    };
    assert_eq!(short.view().host, "nas.local");
    assert_eq!(short.view().tail, "");
}

#[test]
fn the_file_exists_only_while_alerts_are_on() {
    let dir = TestDir::new();
    let path = service_alerts_path(&dir.0);
    assert_eq!(
        ServiceAlertStore::load(&dir.0).unwrap(),
        ServiceAlertStore::default()
    );
    ServiceAlertStore::default().save(&dir.0).unwrap();
    assert!(!path.exists());
    let mut store = enabled(true);
    store.save(&dir.0).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(ServiceAlertStore::load(&dir.0).unwrap(), store);
    // Without a new address only the switch changes.
    store.configure(None, false).unwrap();
    assert_eq!(store.channel(), enabled(false).channel());
    ServiceAlertStore::default().save(&dir.0).unwrap();
    assert!(!path.exists());
    assert!(ServiceAlertStore::default().configure(None, true).is_err());

    std::fs::write(&path, r#"{"channel":"https://secret.test/key"}"#).unwrap();
    let error = ServiceAlertStore::load(&dir.0).unwrap_err();
    assert!(!format!("{error:#}").contains("secret.test"));
    assert_eq!(
        ServiceAlertStore::load_or_unset(&dir.0),
        ServiceAlertStore::default()
    );
    assert!(path.exists());
}
