use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::time::advance;

const SECOND: Duration = Duration::from_secs(1);

#[tokio::test(start_paused = true)]
async fn fifteen_waiters_wake_together_and_share_only_two_lease_slots() {
    // Keep other supervisors running in parallel tests out of this clock.
    static SLOTS: Semaphore = share_slots();
    let web = watch::channel(()).0;
    let ready = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut tasks = JoinSet::new();
    let start = Instant::now();
    for _ in 0..15 {
        let (ready, requests, peak) = (ready.clone(), requests.clone(), peak.clone());
        let mut retry = Reconnect::new("share-http", web.clone());
        tasks.spawn(async move {
            retry
                .wait_for_web(|| std::future::ready(ready.load(Ordering::SeqCst)))
                .await;
            let _permit = SLOTS.acquire().await.unwrap();
            requests.fetch_add(1, Ordering::SeqCst);
            peak.fetch_max(2 - SLOTS.available_permits(), Ordering::SeqCst);
            tokio::task::yield_now().await;
            Instant::now()
        });
    }
    tokio::task::yield_now().await;
    advance(12 * SECOND).await;
    tokio::task::yield_now().await;
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    ready.store(true, Ordering::SeqCst);
    web.send_replace(());
    while let Some(at) = tasks.join_next().await {
        assert_eq!(at.unwrap(), start + 12 * SECOND);
    }
    assert_eq!(requests.load(Ordering::SeqCst), 15);
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn missed_activation_only_rechecks_memory_every_five_seconds() {
    let mut retry = Reconnect::new("share-http", watch::channel(()).0);
    let start = Instant::now();
    let mut checks = 0;
    retry
        .wait_for_web(|| {
            checks += 1;
            std::future::ready(checks == 4)
        })
        .await;
    assert_eq!(start.elapsed(), 15 * SECOND);
    assert_eq!(retry.cap, SECOND);
}

#[tokio::test(start_paused = true)]
async fn one_activation_interrupts_sixty_seconds_only_once() {
    let web = watch::channel(()).0;
    let mut retry = Reconnect::new("share-http", web.clone());
    retry.cap = MAX_RECONNECT_BACKOFF;
    let start = Instant::now();
    tokio::join!(retry.wait(MAX_RECONNECT_BACKOFF), async {
        tokio::time::sleep(SECOND).await;
        web.send_replace(());
    });
    assert_eq!(start.elapsed(), SECOND);
    assert_eq!(retry.cap, SECOND);
    retry.wait(retry.cap).await;
    assert_eq!(start.elapsed(), 2 * SECOND);
}

#[tokio::test(start_paused = true)]
async fn healthy_web_and_continuous_share_refusals_keep_the_old_request_rate() {
    let web = watch::channel(()).0;
    web.send_replace(());
    let mut retry = Reconnect::new("share-http", web);
    let start = Instant::now();
    let mut requests = 0;
    // Use identical full-jitter samples (the upper bound) for both schedules.
    for cap in [1, 2, 4, 8, 16, 32, 60, 60] {
        requests += 1;
        assert_eq!(retry.cap, cap * SECOND);
        retry.lease_failed(Retry::default(), |d| d).await;
    }
    assert_eq!(requests, 8);
    assert_eq!(start.elapsed(), 183 * SECOND);
}

#[tokio::test(start_paused = true)]
async fn only_transient_web_failures_use_the_fast_window() {
    let mut retry = Reconnect::new("client-web", watch::channel(()).0);
    retry.cap = MAX_RECONNECT_BACKOFF;
    for status in [502, 503, 504] {
        assert_eq!(retry.limit(Retry::http(status, None)), 5 * SECOND);
    }
    for status in [401, 409, 429, 500] {
        assert_eq!(retry.limit(Retry::http(status, None)), 60 * SECOND);
    }
    let start = Instant::now();
    retry
        .lease_failed(Retry::http(429, Some(75)), |_| Duration::ZERO)
        .await;
    assert_eq!(start.elapsed(), 75 * SECOND);
    while start.elapsed() < 300 * SECOND {
        let before = Instant::now();
        retry.lease_failed(Retry::network(), |d| d).await;
        assert!(before.elapsed() <= 5 * SECOND);
    }
    assert_eq!(retry.limit(Retry::network()), 60 * SECOND);
    retry.cap = 4 * SECOND;
    retry.connected();
    advance(9 * SECOND).await;
    retry.forward_ended();
    retry.connection_delay(&Ok(TunnelConnectionEnd::Ended));
    assert_eq!(retry.cap, 8 * SECOND);
    // Dropping at once does not buy another five minutes of fast retries.
    assert_eq!(retry.limit(Retry::network()), 8 * SECOND);
    retry.connected();
    advance(10 * SECOND).await;
    retry.forward_ended();
    retry.connection_delay(&Ok(TunnelConnectionEnd::Ended));
    assert_eq!(retry.cap, SECOND);
    retry.cap = MAX_RECONNECT_BACKOFF;
    assert_eq!(retry.limit(Retry::network()), 5 * SECOND);
}

#[test]
fn a_failed_activation_preserves_a_refusal_from_either_control_call() {
    for (activate, check) in [(429, 503), (502, 429)] {
        let failure =
            |status| Retry::http(status, (status == 429).then_some(70)).error("test".into());
        let result = activation_result(failure(activate), Err(failure(check)));
        assert_eq!(
            Retry::classify(&result.unwrap_err()).after,
            Some(70 * SECOND)
        );
    }
    let timeout = || Retry::network().error("timeout".into());
    assert!(Retry::classify(&activation_result(timeout(), Ok(false)).unwrap_err()).fast);
    assert!(activation_result(timeout(), Ok(true)).unwrap());
}
