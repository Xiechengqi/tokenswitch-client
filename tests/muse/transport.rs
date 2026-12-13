//! Offline transport comparison. Run each strategy in a fresh process against loopback.
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

async fn mock() -> (String, Arc<AtomicUsize>) {
    let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/", listen.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(0));
    let connections = count.clone();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listen.accept().await {
            connections.fetch_add(1, Ordering::Relaxed);
            tokio::spawn(async move {
                let mut io = BufReader::new(socket);
                loop {
                    let mut line = String::new();
                    if !matches!(tokio::time::timeout(Duration::from_millis(250),io.read_line(&mut line)).await,Ok(Ok(n)) if n>0)
                    {
                        return;
                    }
                    if line == "\r\n"
                        && io
                            .get_mut()
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    (address, count)
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let strategy = std::env::args().nth(1).unwrap();
    let (origin, direct) = mock().await;
    let (proxy, proxied) = mock().await;
    let mut samples = vec![];
    let mut failed = 0;
    for epoch in 0..3 {
        // Change credentials, then change the explicit forward proxy.
        let clients = (0..if strategy == "isolated" { 4 } else { 1 })
            .map(|_| {
                let mut client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(2))
                    .pool_max_idle_per_host(2);
                if strategy != "shared" {
                    client = client
                        .http1_only()
                        .pool_idle_timeout(Duration::from_secs(60));
                }
                if strategy == "short" {
                    client = client.pool_max_idle_per_host(0);
                }
                if epoch == 2 {
                    client = client.proxy(reqwest::Proxy::http(&proxy).unwrap());
                }
                client.build().unwrap()
            })
            .collect::<Vec<_>>();
        for n in 0..64 {
            if n == 32 {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let mut pending = tokio::task::JoinSet::new();
            for i in 0..if n % 8 == 0 { 8 } else { 1 } {
                let request = clients[(i + n) % clients.len()]
                    .post(&origin)
                    .bearer_auth(format!("fixture-{epoch}"));
                pending.spawn(async move {
                    let start = Instant::now();
                    let mut response = request.send().await?;
                    let chunk = response.chunk().await?.unwrap();
                    assert_eq!(&chunk[..], b"ok");
                    Ok::<_, reqwest::Error>(start.elapsed().as_micros())
                });
            }
            while let Some(r) = pending.join_next().await {
                match r.unwrap() {
                    Ok(n) => samples.push(n),
                    Err(_) => failed += 1,
                }
            }
        }
    }
    samples.sort_unstable();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    println!(
        "{strategy} requests={} failures={failed} median={}us p95={}us direct={} proxy={} {}",
        samples.len(),
        samples[samples.len() / 2],
        samples[samples.len() * 95 / 100],
        direct.load(Ordering::Relaxed),
        proxied.load(Ordering::Relaxed),
        status.lines().find(|l| l.starts_with("VmHWM")).unwrap()
    );
}
