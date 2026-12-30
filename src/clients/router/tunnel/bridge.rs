use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use russh::{client, Channel, ChannelId, ChannelMsg};
use tokio::io::{self, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, Notify, Semaphore, SemaphorePermit};
use tokio::time::{timeout, timeout_at, Instant};

#[cfg(test)]
use super::forward_tcp;
use super::{connect_local, SSH_DISCONNECT_TIMEOUT};

type Remote = Channel<client::Msg>;
#[cfg(test)]
const ACTIVE: usize = 2;
#[cfg(test)]
const ADMITTED: usize = ACTIVE + 1;
const QUEUE_TIMEOUT: Duration = Duration::from_millis(200);
const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(10);
// Router waits up to 600s for the first byte of a non-streaming response.
// The tunnel must stay open longer so Router can return its timeout response.
const IDLE_TIMEOUT: Duration = Duration::from_secs(660);

struct Capacity {
    admitted: Semaphore,
    active: Semaphore,
    max_active: usize,
    queued_bytes: AtomicIsize,
    queue: usize,
    control: bool,
}

impl Capacity {
    const fn bounded(active: usize, queue: usize, control: bool) -> Self {
        Self {
            admitted: Semaphore::const_new(queue),
            active: Semaphore::const_new(active),
            max_active: active,
            queued_bytes: AtomicIsize::new(0),
            queue,
            control,
        }
    }

    fn lane(&self) -> &'static str {
        if self.control {
            "web"
        } else {
            "share"
        }
    }

    fn reject(&self, reason: &'static str) {
        metrics::counter!("tokenswitch_edge_tunnel_rejections_total", "reason" => reason)
            .increment(1);
        metrics::counter!("tokenswitch_tunnel_rejections_total", "lane" => self.lane(), "reason" => reason).increment(1);
    }

    fn can_reuse(&self) -> bool {
        // Leave capacity for an independent Router connection pool.
        self.active.available_permits() > 1
    }

    #[cfg(test)]
    const fn new() -> Self {
        Self::bounded(ACTIVE, ADMITTED, false)
    }
}

static CONTROL: OnceLock<Capacity> = OnceLock::new();
static DATA: OnceLock<Capacity> = OnceLock::new();

pub(crate) fn tunnel_http_reuse_available() -> bool {
    let live = crate::infra::resources::current();
    live.control > 2
        && live.bridges > 2
        && !crate::infra::resources::constrained()
        && [CONTROL.get(), DATA.get()]
            .into_iter()
            .flatten()
            .all(Capacity::can_reuse)
}

// Reserved control bridges cannot be consumed by a slow model stream.
pub(super) fn queue(kind: &str) -> (Sender, Receiver) {
    let limits = crate::infra::resources::limits();
    let (pool, active) = if kind == "client-web" {
        (&CONTROL, limits.web_capacity(false).total())
    } else {
        (&DATA, limits.bridges)
    };
    let capacity = pool.get_or_init(|| {
        let web = kind == "client-web";
        Capacity::bounded(
            active,
            active + if web { 1 } else { active.div_ceil(2) },
            web,
        )
    });
    limited_queue(capacity)
}

fn limited_queue(capacity: &'static Capacity) -> (Sender, Receiver) {
    let (tx, rx) = mpsc::channel(capacity.queue);
    (
        Sender {
            capacity,
            tx,
            pending: BTreeMap::new(),
        },
        Receiver::Limited(rx),
    )
}

pub(super) struct Sender {
    capacity: &'static Capacity,
    tx: mpsc::Sender<LimitedForward>,
    pending: BTreeMap<ChannelId, Weak<Pending>>,
}

pub(super) enum Receiver {
    #[cfg(test)]
    Standard(mpsc::UnboundedReceiver<Remote>),
    Limited(mpsc::Receiver<LimitedForward>),
}

pub(super) enum Forward {
    #[cfg(test)]
    Standard(Remote),
    Limited(LimitedForward),
}

pub(super) struct LimitedForward {
    remote: Remote,
    _admission: SemaphorePermit<'static>,
    capacity: &'static Capacity,
    phase: BridgePhase,
    deadline: Instant,
    pending: Arc<Pending>,
}

// This guard also runs if the channel is cancelled before forward() starts.
struct BridgePhase {
    lane: &'static str,
    state: &'static str,
    since: Instant,
}

impl BridgePhase {
    fn new(lane: &'static str, state: &'static str) -> Self {
        metrics::gauge!("tokenswitch_tunnel_channels", "lane" => lane, "state" => state)
            .increment(1.0);
        Self {
            lane,
            state,
            since: Instant::now(),
        }
    }
}

impl Drop for BridgePhase {
    fn drop(&mut self) {
        metrics::gauge!("tokenswitch_tunnel_channels", "lane" => self.lane, "state" => self.state)
            .decrement(1.0);
        if self.state == "closing" {
            metrics::histogram!("tokenswitch_tunnel_close_seconds", "lane" => self.lane)
                .record(self.since.elapsed().as_secs_f64());
        }
    }
}

// russh 0.46 replenishes SSH windows on receipt and uses an unbounded
// per-channel inbox. Charge the packet as well as its payload. The reader
// may run between russh enqueueing the packet and invoking Handler::data.
#[derive(Default)]
struct Pending {
    backlog: isize,
    aggregate: Option<(&'static AtomicIsize, isize)>,
    bytes: AtomicIsize,
    overloaded: AtomicBool,
    cancel: Notify,
}

// The SSH reader may deliver a packet before Handler::data is polled.
// Signed counters let these operations commute. The last Arc accounts for
// every outstanding byte on cancellation, including a late handler callback.
impl Pending {
    fn account(&self, delta: isize) -> bool {
        let local = self.bytes.fetch_add(delta, Ordering::Relaxed) + delta;
        let total_over = self.aggregate.is_some_and(|(total, limit)| {
            let current = total.fetch_add(delta, Ordering::Relaxed) + delta;
            metrics::gauge!("tokenswitch_client_web_queued_bytes").set(current.max(0) as f64);
            current > limit
        });
        delta > 0
            && (local > self.backlog || total_over)
            && !self.overloaded.swap(true, Ordering::Relaxed)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some((total, _)) = self.aggregate {
            let left = *self.bytes.get_mut();
            let current = total.fetch_sub(left, Ordering::Relaxed) - left;
            metrics::gauge!("tokenswitch_client_web_queued_bytes").set(current.max(0) as f64);
        }
    }
}

fn charge(len: usize) -> isize {
    (len + std::mem::size_of::<ChannelMsg>() + 64) as isize
}

impl Sender {
    pub(super) fn offer(&mut self, remote: Remote) -> bool {
        let ingress = self;
        let Ok(admission) = ingress.capacity.admitted.try_acquire() else {
            ingress.capacity.reject("capacity");
            return false;
        };
        let admitted = if ingress.capacity.control {
            crate::infra::resources::web_bridge_limit() + 1
        } else {
            let bridges = crate::infra::resources::current().bridges;
            bridges + bridges.div_ceil(2)
        };
        if ingress.capacity.queue - ingress.capacity.admitted.available_permits() > admitted {
            ingress.capacity.reject("capacity");
            return false;
        }
        let pending = Arc::new(Pending {
            backlog: crate::infra::resources::bridge_backlog(),
            aggregate: ingress.capacity.control.then(|| {
                (
                    &ingress.capacity.queued_bytes,
                    crate::infra::resources::web_backlog(),
                )
            }),
            bytes: AtomicIsize::new(0),
            overloaded: AtomicBool::new(false),
            cancel: Notify::new(),
        });
        ingress.pending.retain(|_, owner| owner.strong_count() != 0);
        ingress
            .pending
            .insert(remote.id(), Arc::downgrade(&pending));
        ingress
            .tx
            .try_send(LimitedForward {
                remote,
                _admission: admission,
                capacity: ingress.capacity,
                phase: BridgePhase::new(ingress.capacity.lane(), "waiting"),
                deadline: Instant::now() + QUEUE_TIMEOUT,
                pending,
            })
            .is_ok()
    }

    pub(super) fn overloaded(&self, id: ChannelId, len: usize) -> bool {
        let ingress = self;
        let Some(pending) = ingress.pending.get(&id).and_then(Weak::upgrade) else {
            return false;
        };
        if pending.account(charge(len)) {
            ingress.capacity.reject("backlog");
            pending.cancel.notify_one();
            return true;
        }
        false
    }

    pub(super) fn closed(&mut self, id: ChannelId) {
        if let Some(pending) = self.pending.remove(&id).and_then(|owner| owner.upgrade()) {
            pending.cancel.notify_one();
        }
    }
}

impl Receiver {
    pub(super) async fn recv(&mut self) -> Option<Forward> {
        match self {
            #[cfg(test)]
            Self::Standard(rx) => rx.recv().await.map(Forward::Standard),
            Self::Limited(rx) => {
                let job = rx.recv().await?;
                (!rx.is_closed()).then_some(Forward::Limited(job))
            }
        }
    }
}

impl Forward {
    pub(super) async fn forward(self, local_addr: &str) -> io::Result<()> {
        let mut bridge = match self {
            #[cfg(test)]
            Self::Standard(remote) => return forward_tcp(remote.into_stream(), local_addr).await,
            Self::Limited(bridge) => bridge,
        };
        let result = tokio::select! {
            biased;
            _ = bridge.pending.cancel.notified() => return Ok(()),
            result = async {
                // timeout_at polls a ready permit even after its deadline if
                // the accept loop itself was stalled.
                let _active = match timeout_at(bridge.deadline, bridge.capacity.active.acquire()).await {
                    Ok(Ok(permit)) if Instant::now() < bridge.deadline => permit,
                    _ => {
                        bridge.capacity.reject("queue_timeout");
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "tunnel bridge queue timeout"));
                    }
                };
                if bridge.capacity.control && bridge.capacity.max_active - bridge.capacity.active.available_permits()
                    > crate::infra::resources::web_bridge_limit() {
                    bridge.capacity.reject("capacity");
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "Web capacity reduced"));
                }
                bridge.phase = BridgePhase::new(bridge.capacity.lane(), "active");
                pump(&mut bridge.remote, local_addr, &bridge.pending, FIRST_BYTE_TIMEOUT, IDLE_TIMEOUT).await
            } => result,
        };
        bridge.phase = BridgePhase::new(bridge.capacity.lane(), "closing");
        // On a clean two-way EOF let the peer close first. russh 0.46 drops
        // its window state on local CLOSE, so an in-flight WINDOW_ADJUST for
        // the last reply would otherwise kill the entire SSH session.
        if result.is_ok()
            && timeout(SSH_DISCONNECT_TIMEOUT, bridge.pending.cancel.notified())
                .await
                .is_ok()
        {
            return result;
        }
        let _ = timeout(SSH_DISCONNECT_TIMEOUT, bridge.remote.close()).await;
        result
    }
}

async fn pump(
    remote: &mut Remote,
    local_addr: &str,
    pending: &Pending,
    first_byte: Duration,
    idle_timeout: Duration,
) -> io::Result<()> {
    let mut local = connect_local(local_addr).await?;
    let (mut local_in, mut local_out) = local.split();
    let mut remote_out = remote.make_writer();
    let activity = Notify::new();
    let download_done = Notify::new();
    let upload = async {
        while let Some(message) = remote.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    local_out.write_all(&data).await?;
                    pending.account(-charge(data.len()));
                    if !data.is_empty() {
                        activity.notify_one();
                    }
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    pending.account(-charge(data.len()));
                }
                ChannelMsg::Eof => break,
                _ => {}
            }
        }
        local_out.shutdown().await?;
        // A half-closed channel still receives window notifications. Keep
        // draining the SSH inbox for the lifetime of a long response.
        loop {
            tokio::select! {
                _ = download_done.notified() => break,
                packet = remote.wait() => match packet {
                    None => break,
                    Some(ChannelMsg::Data { .. } | ChannelMsg::ExtendedData { .. }) => {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "tunnel data after EOF"));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    };
    let download = async {
        let mut buf = [0_u8; 8192];
        loop {
            let n = local_in.read(&mut buf).await?;
            if n == 0 {
                remote_out.shutdown().await?;
                download_done.notify_one();
                return Ok(());
            }
            // russh 0.46 ChannelTx wakes itself immediately when the remote
            // window is empty. Keep the same write future across retries so
            // partial writes aren't replayed and a slow reader can't spin a CPU.
            let mut write = std::pin::pin!(remote_out.write_all(&buf[..n]));
            let mut delay_ms = 1;
            loop {
                if let std::task::Poll::Ready(result) = futures_util::poll!(write.as_mut()) {
                    result?;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                delay_ms = (delay_ms * 2).min(20);
            }
            activity.notify_one();
        }
    };
    let watchdog = async {
        let mut idle = first_byte;
        while timeout(idle, activity.notified()).await.is_ok() {
            idle = idle_timeout;
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "idle tunnel bridge",
        ))
    };
    tokio::select! {
        result = async { tokio::try_join!(upload, download) } => result.map(|_| ()),
        result = watchdog => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::router::tunnel::{accept_loop, TunnelHandler};
    use async_trait::async_trait;
    use russh::{keys::key::KeyPair, server};
    use tokio::net::TcpListener;

    struct Peer;

    #[async_trait]
    impl server::Handler for Peer {
        type Error = russh::Error;

        async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
            Ok(server::Auth::Accept)
        }
    }

    async fn session(
        fwd_tx: Sender,
    ) -> (client::Handle<TunnelHandler>, server::RunningSession<Peer>) {
        let (client_io, server_io) = io::duplex(128 * 1024);
        let config = server::Config {
            window_size: 2048,
            keys: vec![KeyPair::generate_ed25519()],
            ..Default::default()
        };
        let handler = TunnelHandler {
            fwd_tx,
            expected_fingerprint: None,
            ssh_addr: "in-memory".into(),
        };
        let (client, server) = tokio::join!(
            client::connect_stream(Arc::new(client::Config::default()), client_io, handler),
            server::run_stream(Arc::new(config), server_io, Peer),
        );
        let mut client = client.unwrap();
        assert!(client.authenticate_none("fixture").await.unwrap());
        (client, server.unwrap())
    }

    async fn open(peer: &server::Handle) -> Channel<server::Msg> {
        peer.channel_open_forwarded_tcpip("localhost", 23456, "localhost", 12345)
            .await
            .unwrap()
    }

    async fn closed(mut channel: Channel<server::Msg>) {
        timeout(Duration::from_secs(2), async {
            loop {
                match channel.wait().await {
                    None | Some(ChannelMsg::Close) => break,
                    Some(ChannelMsg::WindowAdjusted { .. }) => continue,
                    other => panic!("expected SSH channel close, received {other:?}"),
                }
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn aggregate_charges_survive_early_delivery_and_cancelled_readers() {
        static TOTAL: AtomicIsize = AtomicIsize::new(0);
        let make = || Pending {
            backlog: 100,
            aggregate: Some((&TOTAL, 120)),
            bytes: AtomicIsize::new(0),
            overloaded: AtomicBool::new(false),
            cancel: Notify::new(),
        };
        let a = make();
        let b = make();
        assert!(!a.account(-40));
        assert!(!a.account(40));
        assert!(!a.account(80));
        assert!(b.account(50));
        assert!(!b.account(1)); // only one CLOSE per channel
        drop(b);
        assert_eq!(TOTAL.load(Ordering::Relaxed), 80);
        assert!(!a.account(-10));
        drop(a);
        assert_eq!(TOTAL.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn reuse_leaves_room_for_separate_router_pools() {
        let cap = Capacity::bounded(3, 5, false);
        let first = cap.active.try_acquire().unwrap();
        assert!(cap.can_reuse());
        let second = cap.active.try_acquire().unwrap();
        assert!(!cap.can_reuse());
        drop((first, second));
        assert!(cap.can_reuse());
    }

    #[tokio::test]
    async fn independent_http_pools_do_not_pin_both_bridges_after_responses() {
        // Each Router pool retains its own idle HTTP/1 connection. First
        // reproduce the old behavior, then exercise the HTTP/1 bridge release policy.
        for finish in [false, true] {
            let capacity = if finish {
                static AFTER: Capacity = Capacity::new();
                &AFTER
            } else {
                static BEFORE: Capacity = Capacity::new();
                &BEFORE
            };
            timeout(Duration::from_secs(5), async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap().to_string();
                let app = crate::test_support::tunnel_http_fixture_router(finish);
                let http = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
                let (tx, rx) = limited_queue(capacity);
                let (_client, server) = session(tx).await;
                let peer = server.handle();
                let run = tokio::spawn(async move { accept_loop(rx, &addr).await });
                let mut idle = Vec::new();
                for i in 0..=ACTIVE {
                    let mut channel = open(&peer).await;
                    let request = if i == 0 {
                        "GET /_share-router/health HTTP/1.1\r\nHost: localhost\r\n\r\n"
                    } else {
                        "GET / HTTP/1.1\r\nHost: localhost\r\nX-Tokenswitch-Ingress-Context: fixture\r\n\r\n"
                    };
                    channel.data(request.as_bytes()).await.unwrap();
                    if !finish && i == ACTIVE {
                        closed(channel).await;
                        break;
                    }
                    let mut bytes = vec![];
                    let mut buf = [0; 512];
                    while !bytes.ends_with(b"data: one\n\ndata: done\n\n") {
                        let n = channel.make_reader().read(&mut buf).await.unwrap();
                        assert_ne!(n, 0, "response truncated");
                        bytes.extend_from_slice(&buf[..n]);
                    }
                    assert!(bytes.starts_with(b"HTTP/1.1 200"));
                    if finish {
                        assert_eq!(channel.make_reader().read(&mut buf).await.unwrap(), 0);
                        channel.close().await.unwrap();
                    } else {
                        idle.push(channel);
                    }
                }
                drop(idle);
                run.abort();
                http.abort();
                let _ = tokio::join!(run, http);
            }).await.unwrap();
        }
    }

    #[tokio::test]
    async fn overload_closes_only_excess_channels_and_releases_capacity() {
        timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            static DATA: Capacity = Capacity::new();
            static CONTROL: Capacity = Capacity::new();
            let (tx, rx) = limited_queue(&DATA);
            let (_client, server) = session(tx).await;
            let peer = server.handle();
            let pump = tokio::spawn(async move { accept_loop(rx, &addr).await });
            let first = open(&peer).await;
            let (mut local, _) = listener.accept().await.unwrap();
            let second = open(&peer).await;
            let (_local2, _) = listener.accept().await.unwrap();
            let waiting = open(&peer).await;
            for _ in 0..20 {
                closed(open(&peer).await).await;
            }

            let (tx, control_rx) = limited_queue(&CONTROL);
            let (_control_client, control) = session(tx).await;
            let control_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let control_addr = control_listener.local_addr().unwrap().to_string();
            let control_pump =
                tokio::spawn(async move { accept_loop(control_rx, &control_addr).await });
            let mut reserved = open(&control.handle()).await;
            let (mut control_local, _) = control_listener.accept().await.unwrap();
            control_local.write_all(b"ok").await.unwrap();
            let mut response = [0; 2];
            reserved
                .make_reader()
                .read_exact(&mut response)
                .await
                .unwrap();
            assert_eq!(&response, b"ok");
            control_pump.abort();
            let _ = control_pump.await;
            closed(waiting).await;
            // While both slots are in use a second generation must wait,
            // then close its own channel rather than connect a third bridge.
            let (tx, next_rx) = limited_queue(&DATA);
            let (_new_client, next) = session(tx).await;
            let addr = listener.local_addr().unwrap().to_string();
            let pump2 = tokio::spawn(async move { accept_loop(next_rx, &addr).await });
            closed(open(&next.handle()).await).await;
            second.close().await.unwrap();
            let mut active = first;
            active.data(&b"input"[..]).await.unwrap();
            active.eof().await.unwrap();
            let mut data = Vec::new();
            local.read_to_end(&mut data).await.unwrap();
            assert_eq!(data, b"input");
            // End exactly on a small SSH window boundary. Its adjustment
            // must not make the next forwarded connection fail.
            let reply = vec![123u8; 256 * 1024];
            local.write_all(&reply).await.unwrap();
            local.shutdown().await.unwrap();
            data.clear();
            active.make_reader().read_to_end(&mut data).await.unwrap();
            assert_eq!(data, reply);
            active.close().await.unwrap();
            let after = open(&peer).await;
            let _restored = listener.accept().await.unwrap();
            after.close().await.unwrap();
            pump.abort();
            pump2.abort();
            let _ = tokio::join!(pump, pump2);
            let _restored_permits = DATA.admitted.acquire_many(ADMITTED as u32).await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn session_loss_releases_silent_bridges_before_reconnecting() {
        static CAPACITY: Capacity = Capacity::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (tx, rx) = limited_queue(&CAPACITY);
        let (client, server) = session(tx).await;
        let run = tokio::spawn(async move { accept_loop(rx, &addr).await });
        let channel = open(&server.handle()).await;
        let (mut local, _) = listener.accept().await.unwrap();
        channel.data(&b"in flight"[..]).await.unwrap();
        local.read_exact(&mut [0; 9]).await.unwrap();
        client
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await
            .unwrap();
        timeout(Duration::from_secs(2), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(CAPACITY.admitted.available_permits(), ADMITTED);
    }

    #[tokio::test]
    async fn late_start_cannot_bypass_the_deadline_with_a_free_permit() {
        static CAPACITY: Capacity = Capacity::new();
        let (tx, mut rx) = limited_queue(&CAPACITY);
        let (_client, server) = session(tx).await;
        let channel = open(&server.handle()).await;
        let mut late = rx.recv().await.unwrap();
        let Forward::Limited(job) = &mut late else {
            unreachable!()
        };
        job.deadline = Instant::now();
        let error = late.forward("127.0.0.1:0").await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        closed(channel).await;
    }

    #[test]
    fn idle_timeout_exceeds_router_first_byte_timeout() {
        let router_persistent_start = Duration::from_secs(600);
        assert!(IDLE_TIMEOUT > router_persistent_start);
    }

    #[tokio::test]
    async fn silent_connections_time_out_before_and_after_activity() {
        static CAPACITY: Capacity = Capacity::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (tx, mut rx) = limited_queue(&CAPACITY);
        let (_client, server) = session(tx).await;
        let peer = server.handle();
        let short = Duration::from_millis(20);
        for started in [false, true] {
            let channel = open(&peer).await;
            let Forward::Limited(mut job) = rx.recv().await.unwrap() else {
                unreachable!()
            };
            if started {
                channel.data(&b"payload"[..]).await.unwrap();
            }
            let first = if started { FIRST_BYTE_TIMEOUT } else { short };
            let result = timeout(
                Duration::from_secs(2),
                pump(&mut job.remote, &addr, &job.pending, first, short),
            )
            .await
            .unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut received = Vec::new();
            stream.read_to_end(&mut received).await.unwrap();
            assert_eq!(received, if started { "payload" } else { "" }.as_bytes());
        }
    }

    #[tokio::test]
    async fn a_stalled_consumer_cannot_accumulate_unbounded_packets() {
        static CAPACITY: Capacity = Capacity::new();
        timeout(Duration::from_secs(10), async {
            let (tx, mut rx) = limited_queue(&CAPACITY);
            let (_client, server) = session(tx).await;
            let peer = server.handle();
            let channel = open(&peer).await;
            let stalled = rx.recv().await.unwrap();
            let body = vec![0; crate::infra::resources::bridge_backlog() as usize];
            let _ = channel.data(&body[..]).await;
            closed(channel).await;
            stalled.forward("127.0.0.1:0").await.unwrap();
            let next = open(&peer).await;
            let job = rx.recv().await.unwrap();
            assert!(job.forward("127.0.0.1:0").await.is_err());
            closed(next).await;
            assert_eq!(CAPACITY.admitted.available_permits(), ADMITTED);
        })
        .await
        .unwrap();
    }
}
