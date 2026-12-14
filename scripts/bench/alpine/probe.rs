//! Offline synthetic client and counted upstream. Run only on the private
//! loopback network prepared by scripts/bench/alpine/run.sh.
mod meter;
use std::{
    collections::BTreeSet,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

static EXPECTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CALLS: AtomicUsize = AtomicUsize::new(0);
static SEQ: AtomicUsize = AtomicUsize::new(0);
static DELAY: AtomicUsize = AtomicUsize::new(25);
static BACKGROUND: AtomicUsize = AtomicUsize::new(0);

fn sleep(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

fn upstream(mut socket: TcpStream) {
    let mut input = BufReader::new(&mut socket);
    let mut length = None;
    let mut line = String::new();
    input.read_line(&mut line).unwrap();
    assert!(line.starts_with("POST /v1/messages "));
    loop {
        line.clear();
        assert!(input.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = Some(v.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; length.unwrap()];
    input.read_exact(&mut bytes).unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let text = body["messages"][0]["content"].as_str().unwrap_or("");
    if text.starts_with("ts-bench-") {
        let (size, fill) = text
            .strip_prefix("ts-bench-")
            .unwrap()
            .split_once('-')
            .unwrap();
        assert_eq!(size.parse::<usize>().unwrap(), fill.len());
        assert!(fill.bytes().all(|b| b == b'q'));
        CALLS.fetch_add(1, SeqCst);
        sleep(DELAY.load(SeqCst) as u64);
    } else {
        BACKGROUND.fetch_add(1, SeqCst);
    }
    let mut answer = json!({"id":"msg_probe","type":"message","model":"claude-sonnet-4","role":"assistant","content":[{"type":"text","text":"probe-done"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":5,"output_tokens":2}});
    let stream = body["stream"] == true;
    let (mime, parts) = if stream {
        answer["content"] = json!([]);
        answer["stop_reason"] = Value::Null;
        answer["usage"]["output_tokens"] = json!(0);
        let frames = [
            json!({"type":"message_start","message":answer}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"probe-done"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":2}}),
            json!({"type":"message_stop"}),
        ];
        (
            "text/event-stream",
            frames
                .iter()
                .map(|v| format!("event: {}\ndata: {v}\n\n", v["type"].as_str().unwrap()))
                .collect::<Vec<_>>(),
        )
    } else {
        ("application/json", vec![answer.to_string()])
    };
    let len = parts.iter().map(String::len).sum::<usize>();
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n").unwrap();
    for part in parts {
        if socket.write_all(part.as_bytes()).is_err() {
            return;
        }
        if stream {
            sleep(10);
        }
    }
}

fn request(path: &str, headers: &str, body: &[u8]) -> std::io::Result<(u16, String)> {
    let mut sock = TcpStream::connect("127.0.0.1:18766")?;
    let timeout = Some(Duration::from_secs(20));
    sock.set_read_timeout(timeout)?;
    sock.set_write_timeout(timeout)?;
    let method = if body.is_empty() { "GET" } else { "POST" };
    write!(sock,"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:18766\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n",body.len())?;
    // A peer rejecting from Content-Length need not consume the whole payload.
    let sent = sock.write_all(body);
    let mut data = Vec::new();
    let read = sock.take(4 * 1024 * 1024).read_to_end(&mut data);
    if data.is_empty() {
        sent?;
        read?;
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let response = String::from_utf8_lossy(&data);
    let (head, reply) = response
        .split_once("\r\n\r\n")
        .ok_or(std::io::ErrorKind::UnexpectedEof)?;
    let code = head
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    if code == 200 {
        sent?;
        read?;
    }
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        let mut decoded = String::new();
        let mut rest = reply;
        loop {
            let (length, data) = rest.split_once("\r\n").unwrap();
            let n = usize::from_str_radix(length, 16).unwrap();
            if n == 0 {
                break;
            }
            decoded.push_str(&data[..n]);
            rest = data[n..].strip_prefix("\r\n").unwrap();
        }
        return Ok((code, decoded));
    }
    Ok((code, reply.to_string()))
}

fn login() -> String {
    let (code, data) = request(
        "/api/auth/login",
        "",
        br#"{"method":"password","password":"isolatedfixture"}"#,
    )
    .unwrap();
    assert_eq!(code, 200, "login");
    let value: Value = serde_json::from_str(&data).unwrap();
    format!(
        "Authorization: Bearer {}\r\n",
        value["token"].as_str().unwrap()
    )
}

fn dashboard(token: &str) -> usize {
    let start = Instant::now();
    let count = thread::scope(|scope| {
        let jobs = ["overview", "trends", "facets", "requests"].map(|name| {
            scope.spawn(move || {
                let (code, data) = request(&format!("/web-api/usage/{name}"), token, b"").unwrap();
                assert_eq!(code, 200, "{name}");
                let v: Value = serde_json::from_str(&data).unwrap();
                assert!(v.get("data").is_some());
                if name == "requests" {
                    let total = v["meta"]["total"].as_u64().unwrap() as usize;
                    let page = v["data"].as_array().unwrap();
                    assert_eq!(page.len(), total.min(50));
                    let mut ids = BTreeSet::new();
                    for row in page {
                        let id = row["requestId"].as_str().unwrap();
                        assert!(ids.insert(id), "duplicate usage entry");
                        if id.starts_with("bench-") {
                            assert_eq!(row["statusCode"], 200);
                            assert_eq!(row["inputTokens"], 5);
                            assert_eq!(row["outputTokens"], 2);
                            if !row["streamStatus"].is_null() {
                                assert_eq!(row["streamStatus"], "completed");
                            }
                        }
                    }
                    // Validate each batch before it can leave the first page.
                    for id in EXPECTED.lock().unwrap().drain(..) {
                        assert!(ids.contains(id.as_str()), "missing signed request");
                    }
                    let digest = hex::encode(Sha256::digest(serde_json::to_vec(&ids).unwrap()));
                    println!("{}", json!({"stage":"page","sha256":digest}));
                    total
                } else {
                    0
                }
            })
        });
        jobs.into_iter().map(|j| j.join().unwrap()).sum::<usize>()
    });
    println!(
        "{}",
        json!({"stage":"dashboard","rows":count,"ms":start.elapsed().as_millis()})
    );
    count
}

fn post(secret: &str, size: usize, stream: bool, declared: bool, expect: u16) -> Instant {
    let bytes=serde_json::to_vec(&json!({"model":"claude-sonnet-4","max_tokens":16,"stream":stream,"messages":[{"role":"user","content":format!("ts-bench-{size}-{}","q".repeat(size))}]})).unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let id = format!("bench-{}-{}", now.as_nanos(), SEQ.fetch_add(1, SeqCst));
    let ctx = json!({"signatureVersion":2,"protocolEpoch":"namespace-flat-1","routerId":"router.test","routeId":"share:edge-share","installationId":"installation-fixture","targetLaneId":"installation-fixture","publicHost":"sample--ownertest.router.test","shareId":"edge-share","requestId":id,"userEmail":"fixture@example.com","method":"POST","pathAndQuery":"/v1/messages","bodySha256":hex::encode(Sha256::digest(&bytes)),"issuedAtMs":now.as_millis()});
    let encoded = B64.encode(ctx.to_string());
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("tokenswitch-router-ingress-v2\nnamespace-flat-1\n{encoded}").as_bytes());
    let sig = B64.encode(mac.finalize().into_bytes());
    let mut headers=format!("x-tokenswitch-ingress-context: {encoded}\r\nx-tokenswitch-ingress-signature: {sig}\r\nanthropic-version: 2023-06-01\r\n");
    if declared {
        headers.push_str("x-tokenswitch-ingress-body-limit: 10485760\r\n");
    }
    let start = Instant::now();
    let (code, out) = request("/v1/messages", &headers, &bytes).unwrap();
    println!(
        "{}",
        json!({"stage":"post","bytes":bytes.len(),"code":code,"sse":stream,"declared":declared,"ms":start.elapsed().as_millis()})
    );
    assert_eq!(code, expect, "unexpected inference status");
    if expect == 200 {
        EXPECTED.lock().unwrap().push(id);
        assert!(out.contains("probe-done"));
        if stream {
            assert!(out.contains("message_stop") && out.contains("output_tokens"));
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&out).unwrap()["usage"]["output_tokens"],
                2
            );
        }
    }
    assert_eq!(request("/ready", "", b"").unwrap().0, 200);
    start
}

fn limit(metrics: &str, name: &str) -> usize {
    let prefix = format!("tokenswitch_resource_{name} ");
    let mut values = metrics
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix));
    let value: usize = values
        .next()
        .expect("missing Client resource metric")
        .parse()
        .unwrap();
    assert!(
        value > 0 && values.next().is_none(),
        "invalid resource ceiling"
    );
    value
}

fn main() {
    let probe_start = Instant::now();
    meter::start(probe_start);
    let secret = fs::read_to_string("secret").unwrap();
    let action = env::args().nth(1).unwrap_or_default();
    let listen = TcpListener::bind("127.0.0.1:18767").unwrap();
    thread::spawn(move || {
        for incoming in listen.incoming() {
            let stream = incoming.unwrap();
            thread::spawn(move || upstream(stream));
        }
    });
    let time = Instant::now();
    while !matches!(request("/ready", "", b""), Ok((200, _))) {
        assert!(
            time.elapsed() < Duration::from_secs(60),
            "readiness timeout"
        );
        sleep(20);
    }
    let ready_ms = time.elapsed().as_millis();
    let (status, metrics) = request("/metrics", "", b"").unwrap();
    assert_eq!(status, 200);
    let body = limit(&metrics, "body_limit_bytes");
    let inflight = limit(&metrics, "inflight_limit");
    let memory = limit(&metrics, "effective_memory_bytes");
    let workers = limit(&metrics, "workers");
    println!(
        "{}",
        json!({"stage":"ready","ms":ready_ms,"resource_policy":"adaptive",
            "memory_bytes":memory,"body_bytes":body,"inflight":inflight,"workers":workers})
    );
    sleep(500);
    let t = Instant::now();
    let auth = login();
    println!("{}", json!({"stage":"login","ms":t.elapsed().as_millis()}));
    let before = dashboard(&auth);
    let mut ok = 0;
    match action.as_str() {
        "read" => {}
        "sample" => {
            for (kib, sse) in [(32, false), (256, true), (512, true), (1000, false)] {
                post(&secret, kib * 1024, sse, true, 200);
                ok += 1;
            }
            for declared in [true, false] {
                post(
                    &secret,
                    1024 * 1024,
                    false,
                    declared,
                    if body <= 1024 * 1024 { 413 } else { 200 },
                );
                ok += usize::from(body > 1024 * 1024);
            }
            DELAY.store(700, SeqCst);
            let earlier = CALLS.load(SeqCst);
            thread::scope(|scope| {
                let first = scope.spawn(|| post(&secret, 256 * 1024, true, true, 200));
                let started = Instant::now();
                while CALLS.load(SeqCst) == earlier {
                    assert!(
                        started.elapsed() < Duration::from_secs(3),
                        "first transfer missing"
                    );
                    sleep(5);
                }
                post(
                    &secret,
                    32 * 1024,
                    false,
                    true,
                    if inflight == 1 { 503 } else { 200 },
                );
                first.join().unwrap();
            });
            ok += if inflight == 1 { 1 } else { 2 };
            DELAY.store(25, SeqCst);
            post(&secret, 32 * 1024, false, true, 200);
            ok += 1;
        }
        "auth" => {
            assert_eq!(inflight, 1, "auth checks the single-slot overload boundary");
            assert_eq!(limit(&metrics, "working_budget_bytes"), 20 * 1024 * 1024);
            DELAY.store(2600, SeqCst);
            thread::scope(|scope| {
                let stream = scope.spawn(|| post(&secret, 256 * 1024, true, true, 200));
                let started = Instant::now();
                while CALLS.load(SeqCst) == 0 {
                    assert!(started.elapsed() < Duration::from_secs(3));
                    sleep(5);
                }
                let attempts = [0, 1].map(|_| {
                    scope.spawn(|| {
                        let t = Instant::now();
                        let (code, _) = request(
                            "/api/auth/login",
                            "",
                            br#"{"method":"password","password":"isolatedfixture"}"#,
                        )
                        .unwrap();
                        println!(
                            "{}",
                            json!({"stage":"busy_login","code":code,"ms":t.elapsed().as_millis()})
                        );
                        assert_eq!(code, 503);
                        assert!(t.elapsed() < Duration::from_secs(2));
                    })
                });
                for _ in 0..8 {
                    let t = Instant::now();
                    assert_eq!(request("/api/auth/me", &auth, b"").unwrap().0, 200);
                    println!(
                        "{}",
                        json!({"stage":"control","ms":t.elapsed().as_millis()})
                    );
                    sleep(180);
                }
                for job in attempts {
                    job.join().unwrap();
                }
                stream.join().unwrap();
            });
            let _ = login();
            ok += 1;
        }
        "idle" => {
            let seconds = env::args().nth(2).unwrap().parse::<u64>().unwrap();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(seconds) {
                let t = Instant::now();
                assert_eq!(request("/ready", "", b"").unwrap().0, 200);
                println!(
                    "{}",
                    json!({"stage":"control","ms":t.elapsed().as_millis()})
                );
                sleep(1000);
            }
        }
        "loop" | "rate" => {
            let amount = env::args().nth(2).unwrap().parse::<usize>().unwrap();
            let interval = env::args().nth(3).unwrap().parse::<u64>().unwrap();
            if action == "rate" {
                assert!(
                    amount > 0 && interval > 0,
                    "rate requires a positive count and interval"
                );
                println!(
                    "{}",
                    json!({"stage":"rate_plan","slots":amount,"interval_ms":interval})
                );
            }
            let epoch = Instant::now();
            for i in 0..amount {
                let sse = i % 3 == 0;
                let sent = post(
                    &secret,
                    if action == "rate" {
                        32 * 1024
                    } else {
                        [32, 256, 512][i % 3] * 1024
                    },
                    sse,
                    true,
                    200,
                );
                ok += 1;
                if i % 10 == 9 {
                    assert_eq!(dashboard(&auth), before + ok);
                }
                if i % 60 == 59 {
                    let _ = login();
                }
                if action == "rate" {
                    // A delayed iteration can catch up with a burst. Record when the
                    // HTTP call began so later posts cannot hide an empty interval.
                    println!(
                        "{}",
                        json!({"stage":"rate_sent","index":i,
                        "start_us":sent.duration_since(epoch).as_micros()})
                    );
                    let target = Duration::from_millis(interval.saturating_mul(i as u64 + 1));
                    thread::sleep(target.saturating_sub(epoch.elapsed()));
                } else {
                    sleep(interval);
                }
            }
        }
        _ => panic!("expected sample, read, auth, idle <seconds>, loop/rate <count> <interval-ms>"),
    }
    sleep(300);
    // A full standby interval can outlast the initial admin session.
    let final_auth = if action == "idle" { login() } else { auth };
    let after = dashboard(&final_auth);
    assert_eq!(after, before + ok);
    assert_eq!(CALLS.load(SeqCst), ok);
    println!(
        "{}",
        json!({"stage":"verified","probe_elapsed_ms":probe_start.elapsed().as_millis(),
        "before":before,"after":after,"upstream":ok,"background":BACKGROUND.load(SeqCst)})
    );
}
