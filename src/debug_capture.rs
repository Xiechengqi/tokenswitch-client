//! Owner-scoped, short lived diagnostic sessions. No outbound requests or audit uploads.
//! Keep the implementation identical in the two independently built services.
use axum::{
    body::Body,
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};

use axum::Json;
use base64::Engine;

use base64::engine::general_purpose::STANDARD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};

use chacha20poly1305::XChaCha20Poly1305;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;
use zeroize::Zeroizing;

const MIB: usize = 1024 * 1024;
const LIMIT: usize = 32 * MIB;
type ResultApi<T> = Result<T, StatusCode>;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const MISS: StatusCode = StatusCode::NOT_FOUND;
const FULL: StatusCode = StatusCode::INSUFFICIENT_STORAGE;
const BUSY: StatusCode = StatusCode::TOO_MANY_REQUESTS;
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    session_id: String,
    share_id: String,
    level: String,
    #[serde(default)]
    client_family: Option<String>,
    #[serde(default)]
    user_agent_contains: Option<String>,
    duration_seconds: u64,
    max_requests: usize,
    #[serde(rename = "maxStorageMiB")]
    max_storage_mi_b: usize,
    retention_seconds: u64,
    #[serde(default)]
    stop_when: Option<Condition>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Condition {
    finish_reason: String,
    min_history_tool_calls: usize,
    published_tool_calls: usize,
}
struct Session {
    options: Options,
    owner: String,
    until: u64,
    expires: u64,
    used: usize,
    started: usize,
    rows: Vec<Value>,
    key: Arc<Zeroizing<[u8; 32]>>,
    dir: PathBuf,
}
impl Session {
    fn active(&self) -> bool {
        now() < self.until
            && self.started < self.options.max_requests
            && self.used < self.options.max_storage_mi_b * MIB
    }
    fn status(&self) -> Value {
        json!({"sessionId":self.options.session_id,"settings":self.options,"status":if self.active(){"active"}else{"stopped"},"expiresAt":self.until,"deleteAt":self.expires,"started":self.started,"finished":self.rows.len(),"storageBytes":self.used})
    }
}
struct Registry {
    sessions: Mutex<HashMap<String, Session>>,
    memory: Arc<Semaphore>,
    reads: Arc<Semaphore>,
    lost: AtomicUsize,
}
static REG: OnceLock<Registry> = OnceLock::new();
fn registry() -> &'static Registry {
    REG.get_or_init(|| Registry {
        sessions: Mutex::default(),
        memory: Arc::new(Semaphore::new(64 * MIB)),
        reads: Arc::new(Semaphore::new(1)),
        lost: AtomicUsize::new(0),
    })
}
fn sweep() {
    let Ok(mut map) = registry().sessions.lock() else {
        return;
    };
    map.retain(|_, s| {
        if now() < s.expires {
            return true;
        }
        let _ = std::fs::remove_dir_all(&s.dir);
        false
    });
}
fn init(root: &Path) -> ResultApi<()> {
    static CLEAN: OnceLock<()> = OnceLock::new();
    let dir = root.join("debug-capture");
    std::fs::create_dir_all(&dir).map_err(|_| FULL)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(|_| FULL)?;
    }
    CLEAN.get_or_init(|| {
        // Keys are process-local. Only remove our own session directories after a restart.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if Uuid::parse_str(&entry.file_name().to_string_lossy()).is_ok() {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        tokio::spawn(async {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                let _ = tokio::task::spawn_blocking(sweep).await;
            }
        });
    });
    Ok(())
}
#[derive(Serialize, Deserialize)]
pub(crate) struct Event {
    pub at_us: u64,
    pub stage: String,
    pub data: Value,
}
#[derive(Default)]
struct Bundle {
    events: Vec<Event>,
    permits: Vec<OwnedSemaphorePermit>,
    bytes: usize,
    loss: Option<&'static str>,
}
struct Inner {
    sid: String,
    id: String,
    start: Instant,
    level: String,
    key: Arc<Zeroizing<[u8; 32]>>,
    bundle: Mutex<Bundle>,
}
#[derive(Clone, Default)]
pub(crate) struct Capture(Option<Arc<Inner>>);
pub(crate) fn begin(
    root: &Path,
    id: &str,
    share: &str,
    email: &str,
    family: &str,
    user_agent: &str,
) -> Capture {
    let Some(reg) = REG.get() else {
        return Capture::default();
    };
    let Ok(mut map) = reg.sessions.lock() else {
        return Capture::default();
    };
    for s in map.values_mut() {
        if !s.active()
            || s.dir.parent().and_then(Path::parent) != Some(root)
            || share != s.options.share_id
            || s.options.user_agent_contains.as_ref().is_some_and(|q| {
                !user_agent
                    .to_ascii_lowercase()
                    .contains(&q.to_ascii_lowercase())
            })
            || !email.eq_ignore_ascii_case(&s.owner)
            || s.options
                .client_family
                .as_deref()
                .is_some_and(|v| v != family)
        {
            continue;
        }
        s.started += 1;
        return Capture(Some(Arc::new(Inner {
            sid: s.options.session_id.clone(),
            id: id.to_string(),
            level: s.options.level.clone(),
            start: Instant::now(),
            key: s.key.clone(),
            bundle: Mutex::default(),
        })));
    }
    Capture::default()
}
fn redact(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                let key = k.to_ascii_lowercase().replace(['_', '-'], "");
                if matches!(
                    key.as_str(),
                    "token"
                        | "apikey"
                        | "authorization"
                        | "cookie"
                        | "setcookie"
                        | "signature"
                        | "fingerprint"
                        | "password"
                        | "secret"
                        | "encryptedcontent"
                        | "reasoningcontent"
                        | "thinking"
                ) || key.ends_with("token")
                    || key.ends_with("secret")
                {
                    *v = json!("[redacted]")
                } else {
                    redact(v)
                }
            }
        }
        Value::Array(a) => {
            for v in a {
                redact(v)
            }
        }
        _ => (),
    }
}
impl Capture {
    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }
    pub fn detailed(&self) -> bool {
        self.0.as_ref().is_some_and(|c| c.level != "summary")
    }
    #[allow(dead_code)]
    pub fn wire(&self) -> bool {
        self.0.as_ref().is_some_and(|c| c.level == "wire")
    }
    pub fn incomplete(&self, why: &'static str) {
        if let Some(c) = &self.0 {
            if let Ok(mut b) = c.bundle.lock() {
                b.loss = Some(why);
            }
        }
    }
    pub fn event(&self, stage: &str, data: Value) {
        let Some(c) = &self.0 else { return };
        let Ok(mut b) = c.bundle.lock() else { return };
        if b.loss.is_some() {
            return;
        }
        let n = serde_json::to_vec(&data).map_or(LIMIT, |v| v.len()) + 256;
        if b.bytes + n > LIMIT || b.events.len() >= 16384 {
            b.loss = Some("request_limit");
            return;
        }
        let Ok(p) = registry().memory.clone().try_acquire_many_owned(n as u32) else {
            b.loss = Some("memory_limit");
            return;
        };
        b.bytes += n;
        b.permits.push(p);
        b.events.push(Event {
            at_us: c.start.elapsed().as_micros() as u64,
            stage: stage.to_owned(),
            data,
        });
    }
    pub fn document(&self, stage: &str, mut data: Value) {
        if self.detailed() {
            redact(&mut data);
            self.event(stage, data)
        }
    }
    pub fn input(&self, bytes: &[u8]) {
        if !self.enabled() {
            return;
        }
        if bytes.len() > LIMIT / 2 {
            self.incomplete("input_limit");
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
            self.incomplete("non_json_input");
            return;
        };
        let calls = v["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| m["tool_calls"].as_array().map_or(0, Vec::len))
            .sum::<usize>();
        self.event("input",json!({"model":v["model"].as_str(),"bytes":bytes.len(),"sha256":hex::encode(Sha256::digest(bytes)),"originalToolCount":v["tools"].as_array().map_or(0,Vec::len),"historyToolCalls":calls,"toolChoice":v["tool_choice"].as_str(),"parallel":v["parallel_tool_calls"].as_bool(),"stream":v["stream"].as_bool()}));
        self.document("request-original", v);
    }
    pub fn chunk(&self, stage: &str, data: &[u8]) {
        if self.detailed() || (stage == "downstream" && self.enabled()) {
            if data.len() > LIMIT / 2 {
                self.incomplete("chunk_limit")
            } else {
                self.event(stage, json!(B64.encode(data)))
            }
        }
    }
    pub fn response(self, mut r: Response) -> Response {
        if !self.enabled() {
            return r;
        }
        self.event("status", json!(r.status().as_u16()));
        let body = std::mem::take(r.body_mut());
        *r.body_mut() = Body::new(Tap {
            body,
            capture: self,
            done: false,
        });
        r
    }
}
struct Tap {
    body: Body,
    capture: Capture,
    done: bool,
}
impl http_body::Body for Tap {
    type Data = bytes::Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let polled = std::pin::Pin::new(&mut self.body).poll_frame(cx);
        match &polled {
            std::task::Poll::Ready(Some(Ok(f))) => {
                if let Some(data) = f.data_ref() {
                    self.capture.chunk("downstream", data)
                }
                self.done = self.body.is_end_stream()
            }
            std::task::Poll::Ready(Some(Err(_))) => self.capture.incomplete("stream_error"),
            std::task::Poll::Ready(None) => self.done = true,
            _ => (),
        }
        polled
    }
    fn size_hint(&self) -> http_body::SizeHint {
        http_body::Body::size_hint(&self.body)
    }
    fn is_end_stream(&self) -> bool {
        http_body::Body::is_end_stream(&self.body)
    }
}
impl Drop for Tap {
    fn drop(&mut self) {
        if !self.done && !http_body::Body::is_end_stream(&self.body) {
            self.capture.incomplete("downstream_cancelled")
        }
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        let Ok(b) = self.bundle.get_mut() else { return };
        if !b.events.iter().any(|e| e.stage == "status") {
            b.loss.get_or_insert("no_response");
        }
        let summary_only = self.level == "summary";
        let bundle = std::mem::take(b);
        let sid = self.sid.clone();
        let id = self.id.clone();
        let key = self.key.clone();
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn_blocking(move || persist(sid, id, key, bundle, summary_only));
        }
    }
}
pub(crate) fn binary(e: &Event) -> Option<Vec<u8>> {
    B64.decode(e.data.as_str()?).ok()
}
// Triage only: even a deliberately requested final answer can look like a
// progress update. Never change the stream, tool policy or retry behaviour.
fn announces_next_action(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "继续读",
        "继续查看",
        "继续检查",
        "接下来读",
        "接下来查看",
        "接下来检查",
        "再看",
        "快速扫",
        "快速浏览",
        "i'll read",
        "i’ll read",
        "i will read",
        "let me read",
        "let me check",
        "let me inspect",
        "i'll check",
        "i’ll check",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

fn summarize(events: &[Event]) -> Value {
    let mut data = json!({});
    let mut bytes = Vec::new();
    let mut upstream = Sha256::new();
    let mut saw_client = false;
    let mut ids = std::collections::BTreeSet::new();
    let mut frames = 0;
    for e in events {
        if e.stage == "attempt" {
            ids.clear();
            frames = 0;
        }
        if e.stage == "response-decoded" {
            frames += 1;
            for call in e.data["calls"].as_array().into_iter().flatten() {
                if let Some(id) = call["id"].as_str().filter(|x| !x.is_empty()) {
                    ids.insert(id);
                }
            }
        }
        match e.stage.as_str() {
            "input" | "provider" | "attempt" | "terminal" => {
                if let Some(m) = e.data.as_object() {
                    for (k, v) in m {
                        data[k] = v.clone()
                    }
                }
            }
            "status" => data["status"] = e.data.clone(),
            "client-response" => {
                if let Some(b) = binary(e) {
                    saw_client = true;
                    upstream.update(b);
                }
            }
            "downstream" => {
                if let Some(b) = binary(e) {
                    bytes.extend(b)
                }
            }
            _ => (),
        }
    }
    if saw_client {
        data["clientResponseSha256"] = json!(hex::encode(upstream.finalize()));
    }
    if frames > 0 {
        data["nativeToolCalls"] = json!(ids.len());
        data["nativeFrames"] = json!(frames);
    }
    let mut tools = std::collections::BTreeSet::new();
    const SHORT_LIMIT: usize = 150;
    let mut visible_chars = 0;
    let mut short_text = String::new();
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(v) = serde_json::from_slice::<Value>(line.strip_prefix(b"data:").unwrap_or(line))
        else {
            continue;
        };
        if let Some(choice) = v["choices"].get(0) {
            if let Some(reason) = choice["finish_reason"].as_str() {
                data["finishReason"] = json!(reason)
            }
            for part in ["delta", "message"] {
                if let Some(content) = choice[part]["content"].as_str() {
                    visible_chars += content.chars().count();
                    if visible_chars <= SHORT_LIMIT {
                        short_text.push_str(content);
                    }
                }
                for (i, t) in choice[part]["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    tools.insert(t["index"].as_u64().unwrap_or(i as u64));
                }
            }
        }
    }
    if !bytes.is_empty() {
        data["publishedToolCalls"] = json!(tools.len());
        data["outputSha256"] = json!(hex::encode(Sha256::digest(&bytes)))
    }
    if data["finishReason"].is_string() {
        data["visibleTextChars"] = json!(visible_chars);
    }
    if data["finishReason"] == "stop" && data["publishedToolCalls"] == 0 {
        data["diagnosis"] = json!(if !ids.is_empty()
            || data["parsedToolCalls"].as_u64().unwrap_or(0) > 0
        {
            "check_tool_conversion"
        } else if data["family"] == "codebuddy"
            && data["chat"] == true
            && data["nativeStop"] == 2
            && data["nativeToolCalls"] == 0
            && data["parsedToolCalls"] == 0
            && data["upstreamToolCount"].as_u64().unwrap_or(0) > 0
            && data["historyToolCalls"].as_u64().unwrap_or(0) >= 5
            && visible_chars <= SHORT_LIMIT
            && announces_next_action(&short_text)
        {
            "possible_progress_only_stop"
        } else {
            "text_stop_no_published_tools"
        });
    }
    data
}
fn persist(
    sid: String,
    id: String,
    key: Arc<Zeroizing<[u8; 32]>>,
    mut b: Bundle,
    summary_only: bool,
) {
    let summary = summarize(&b.events);
    if summary_only {
        b.events.retain(|e| e.stage != "downstream");
    }
    let Ok(plain) = serde_json::to_vec(&b.events) else {
        return;
    };
    let nonce = rand::thread_rng().r#gen::<[u8; 24]>();
    let cipher = XChaCha20Poly1305::new((&**key).into());
    let Ok(encrypted) = cipher.encrypt(
        (&nonce).into(),
        Payload {
            msg: &plain,
            aad: id.as_bytes(),
        },
    ) else {
        return;
    };
    let Ok(mut map) = registry().sessions.lock() else {
        return;
    };
    let Some(s) = map.get_mut(&sid).filter(|s| Arc::ptr_eq(&key, &s.key)) else {
        return;
    };
    let dir = s.dir.clone();
    let size = encrypted.len() + 24;
    let mut loss = b.loss;
    let store = s.used + size <= s.options.max_storage_mi_b * MIB;
    if store {
        s.used += size
    } else {
        s.until = now();
        loss = Some("storage_limit")
    }
    drop(map);
    let file = dir.join(hex::encode(Sha256::digest(id.as_bytes())));
    if store
        && (fs2::available_space(&dir).unwrap_or(0) < 2 * 1024 * 1024 * 1024
            || std::fs::write(file, [nonce.as_slice(), encrypted.as_slice()].concat()).is_err())
    {
        loss = Some("storage_error")
    }
    let Ok(mut map) = registry().sessions.lock() else {
        return;
    };
    let Some(s) = map.get_mut(&sid).filter(|s| Arc::ptr_eq(&key, &s.key)) else {
        return;
    };
    if loss.is_some() {
        registry().lost.fetch_add(1, Ordering::Relaxed);
    }
    if loss.is_none()
        && s.options.stop_when.as_ref().is_some_and(|c| {
            summary["finishReason"] == c.finish_reason
                && summary["historyToolCalls"].as_u64().unwrap_or(0)
                    >= c.min_history_tool_calls as u64
                && summary["publishedToolCalls"] == c.published_tool_calls
        })
    {
        s.until = now()
    }
    s.rows.push(json!({"requestId":id,"sequence":s.rows.len()+1,"captureComplete":loss.is_none(),"loss":loss,"summary":summary}));
}
fn manage(
    root: &Path,
    owner: &str,
    method: &Method,
    path: &[&str],
    body: &[u8],
) -> ResultApi<Value> {
    let mut map = registry().sessions.lock().map_err(|_| BUSY)?;
    match (method, path) {
        (&Method::GET, ["status"]) => Ok(
            json!({"enabled":map.values().any(|s|s.active()),"schemaVersion":1,"incomplete":registry().lost.load(Ordering::Relaxed)}),
        ),
        (&Method::GET, ["sessions"]) => Ok(Value::Array(
            map.values()
                .filter(|s| s.owner == owner)
                .map(Session::status)
                .collect(),
        )),
        (&Method::POST, ["sessions"]) => {
            let o: Options = serde_json::from_slice(body).map_err(|_| BAD)?;
            if Uuid::parse_str(&o.session_id)
                .map(|v| v.to_string())
                .ok()
                .as_ref()
                != Some(&o.session_id)
                || o.user_agent_contains
                    .as_ref()
                    .is_some_and(|q| q.trim().is_empty() || q.len() > 100)
                || o.client_family
                    .as_ref()
                    .is_some_and(|q| q.trim().is_empty() || q.len() > 100)
                || o.share_id.is_empty()
                || o.share_id.len() > 128
                || !matches!(o.level.as_str(), "summary" | "context" | "wire")
                || !(1..=3600).contains(&o.duration_seconds)
                || !(1..=86400).contains(&o.retention_seconds)
                || !(1..=500).contains(&o.max_requests)
                || !(1..=512).contains(&o.max_storage_mi_b)
            {
                return Err(BAD);
            }
            if let Some(s) = map.get(&o.session_id) {
                return if s.options == o && s.owner == owner {
                    Ok(s.status())
                } else {
                    Err(StatusCode::CONFLICT)
                };
            }
            if map
                .values()
                .any(|s| s.active() && s.options.share_id == o.share_id)
            {
                return Err(StatusCode::CONFLICT);
            }
            if map.len() >= 32
                || map
                    .values()
                    .map(|s| s.options.max_storage_mi_b)
                    .sum::<usize>()
                    + o.max_storage_mi_b
                    > 2048
            {
                return Err(FULL);
            }
            let dir = root.join("debug-capture").join(&o.session_id);
            if fs2::available_space(root).unwrap_or(0) < 2 * 1024 * 1024 * 1024 + LIMIT as u64 {
                return Err(FULL);
            }
            std::fs::create_dir(&dir).map_err(|_| FULL)?;
            let until = now() + o.duration_seconds;
            let s = Session {
                owner: owner.to_string(),
                expires: until + o.retention_seconds,
                until,
                started: 0,
                used: 0,
                rows: vec![],
                dir,
                key: Arc::new(Zeroizing::new(rand::random())),
                options: o,
            };
            let status = s.status();
            map.insert(s.options.session_id.clone(), s);
            Ok(status)
        }
        (&Method::POST, ["stop-all"]) => {
            for s in map.values_mut().filter(|s| s.owner == owner) {
                s.until = now()
            }
            Ok(json!({"stopped":true}))
        }
        (_, ["sessions", sid, tail @ ..]) => {
            let s = map
                .get_mut(*sid)
                .filter(|s| s.owner == owner && now() < s.expires)
                .ok_or(MISS)?;
            match (method, tail) {
                (&Method::GET, []) => Ok(s.status()),
                (&Method::GET, ["requests"]) | (&Method::GET, ["requests", "wait"]) => {
                    Ok(Value::Array(s.rows.clone()))
                }
                (&Method::POST, ["stop"]) => {
                    s.until = s.until.min(now());
                    Ok(s.status())
                }
                (&Method::POST, ["extend"]) if s.active() => {
                    s.until = (s.until + 900).min(now() + 3600);
                    s.expires = s.until + s.options.retention_seconds;
                    Ok(s.status())
                }
                (&Method::DELETE, []) => {
                    std::fs::remove_dir_all(&s.dir).map_err(|_| FULL)?;
                    map.remove(*sid);
                    Ok(json!({"deleted":true}))
                }
                _ => Err(BAD),
            }
        }
        _ => Err(MISS),
    }
}
fn read_request(
    owner: &str,
    id: &str,
    tail: &[&str],
    replay: fn(&[Event]) -> Value,
) -> ResultApi<Value> {
    let map = registry().sessions.lock().map_err(|_| BUSY)?;
    let (s, row) = map
        .values()
        .filter(|s| s.owner == owner && now() < s.expires)
        .find_map(|s| {
            s.rows
                .iter()
                .find(|v| v["requestId"] == id)
                .map(|v| (s, v.clone()))
        })
        .ok_or(MISS)?;
    if tail.is_empty() {
        return Ok(row);
    }
    let key = s.key.clone();
    let path = s.dir.join(hex::encode(Sha256::digest(id.as_bytes())));
    drop(map);
    let bytes = std::fs::read(path).map_err(|_| MISS)?;
    if bytes.len() < 40 {
        return Err(BAD);
    }
    let cipher = XChaCha20Poly1305::new((&**key).into());
    let plain = cipher
        .decrypt(
            (&bytes[..24]).into(),
            Payload {
                msg: &bytes[24..],
                aad: id.as_bytes(),
            },
        )
        .map_err(|_| BAD)?;
    let mut events: Vec<Event> = serde_json::from_slice(&plain).map_err(|_| BAD)?;
    match tail {
        ["timeline"] => Ok(Value::Array(
            events
                .iter()
                .map(|e| json!({"atUs":e.at_us,"stage":e.stage}))
                .collect(),
        )),
        ["artifacts"] => {
            let stages = events
                .iter()
                .map(|e| &e.stage)
                .collect::<std::collections::BTreeSet<_>>();
            Ok(json!(stages))
        }
        ["artifacts", stage] => {
            events.retain(|e| e.stage == *stage);
            Ok(json!(events))
        }
        ["export"] => Ok(json!({"schemaVersion":1,"request":row,"events":events})),
        ["replay"] if row["captureComplete"] == true => Ok(replay(&events)),
        ["replay"] => Err(StatusCode::CONFLICT),
        _ => Err(MISS),
    }
}
#[derive(Deserialize, Default)]
pub(crate) struct Wait {
    #[serde(default)]
    after: usize,
    #[serde(default)]
    timeout: u64,
}
pub(crate) async fn api(
    root: &Path,
    owner: &str,
    method: Method,
    path: String,
    q: Wait,
    body: bytes::Bytes,
    replay: fn(&[Event]) -> Value,
) -> ResultApi<Response> {
    if owner.is_empty() || body.len() > 8192 {
        return Err(BAD);
    }
    init(root)?;

    let action = path.clone();
    let parts = path.split('/').collect::<Vec<_>>();
    let result = if let ["requests", id, tail @ ..] = parts.as_slice() {
        if (method != Method::GET || tail == ["replay"])
            && !(method == Method::POST && tail == ["replay"])
        {
            return Err(BAD);
        }
        let permit = registry()
            .reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| BUSY)?;
        let owner = owner.to_owned();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || {
            let _guard = permit;
            let p = path.split('/').skip(2).collect::<Vec<_>>();
            read_request(&owner, &id, &p, replay).map(|data| Json(data).into_response())
        })
        .await
        .map_err(|_| BUSY)??
    } else {
        let deadline = Instant::now() + Duration::from_secs(q.timeout.min(30));
        loop {
            let mut v = manage(root, owner, &method, &parts, &body)?;
            if parts.last() == Some(&"wait") {
                let a = v.as_array_mut().ok_or(BAD)?;
                a.retain(|r| r["sequence"].as_u64().unwrap_or(0) > q.after as u64);
                if a.is_empty() && Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    continue;
                }
            }
            break Json(v).into_response();
        }
    };
    tracing::info!(%method, %action, "owner accessed request debug API");
    let mut result = result;
    result.headers_mut().insert(
        "cache-control",
        axum::http::HeaderValue::from_static("no-store"),
    );
    Ok(result)
}

#[allow(dead_code)]
pub(crate) fn transport_replay(events: &[Event]) -> Value {
    let summary = summarize(events);
    json!({"mode":"router_transport","sameBody":summary["clientResponseSha256"].as_str().map(|v|v==summary["outputSha256"]),"summary":summary})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn debug_capture_limits_owner_isolation_and_ciphertext() {
        let sid = Uuid::new_v4().to_string();
        let root = std::env::temp_dir().join(&sid);
        let owner = "test@example.org";
        init(&root).unwrap();
        let body=serde_json::to_vec(&json!({"sessionId":sid,"shareId":"test","level":"wire",
        "durationSeconds":60,"maxRequests":2,"maxStorageMiB":2,"retentionSeconds":60,
        "userAgentContains":"example","stopWhen":{"finishReason":"stop","minHistoryToolCalls":1,"publishedToolCalls":0}})).unwrap();
        let start = |body: &[u8]| manage(&root, owner, &Method::POST, &["sessions"], body);
        assert_eq!(start(&body).unwrap()["status"], "active");
        assert_eq!(start(&body).unwrap()["started"], 0);
        assert!(start(b"{}").is_err());
        let begin = |email, share, ua| begin(&root, "id", share, email, "", ua);
        assert!(!begin(owner, "wrong", "example").enabled());
        assert!(!begin("other@example.org", "test", "example").enabled());
        assert!(!begin(owner, "test", "unrelated").enabled());
        let c = begin(owner, "test", "Example/1");
        c.input(
            br#"{"messages":[{"tool_calls":[{}]}],"password":"secret-test","model":"fixture"}"#,
        );
        let original = "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n";
        let body = c.response(original.into_response()).into_body();
        assert_eq!(axum::body::to_bytes(body, 1024).await.unwrap(), original);
        let list = || {
            manage(
                &root,
                owner,
                &Method::GET,
                &["sessions", &sid, "requests"],
                &[],
            )
            .unwrap()
        };
        for _ in 0..200 {
            if !list().as_array().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(list()[0]["summary"]["finishReason"], "stop");
        assert_eq!(list()[0]["captureComplete"], true);
        assert!(!begin(owner, "test", "example").enabled());
        let export = |who| read_request(who, "id", &["export"], |_| Value::Null);
        assert!(export("other").is_err());
        let data = export(owner).unwrap().to_string();
        assert!(data.contains("fixture") && !data.contains("secret-test"));
        let file = root
            .join("debug-capture")
            .join(&sid)
            .join(hex::encode(Sha256::digest(b"id")));
        assert!(!String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains("fixture"));
        std::fs::write(file, b"tampered").unwrap();
        assert!(export(owner).is_err());
        manage(&root, owner, &Method::DELETE, &["sessions", &sid], &[]).unwrap();
        assert!(export(owner).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn debug_capture_progress_signal_is_bounded_and_preserves_tool_loss_priority() {
        let check = |history: usize, text: &str, parsed: usize| {
            let mut events = vec![
                Event {
                    at_us: 0,
                    stage: "provider".into(),
                    data: json!({"chat":true,"family":"codebuddy","upstreamToolCount":25,"historyToolCalls":history}),
                },
                Event {
                    at_us: 1,
                    stage: "response-decoded".into(),
                    data: json!({"calls":[]}),
                },
                Event {
                    at_us: 2,
                    stage: "terminal".into(),
                    data: json!({"nativeStop":2,"parsedToolCalls":parsed}),
                },
            ];
            let sse = format!(
                "data: {}\ndata: {}\n",
                json!({"choices":[{"delta":{"content":"继续"}}]}),
                json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]})
            );
            events.extend(sse.as_bytes().chunks(7).map(|b| Event {
                at_us: 3,
                stage: "downstream".into(),
                data: json!(B64.encode(b)),
            }));
            summarize(&events)
        };
        for text in [
            "主体脉络已清晰。快速扫一遍其余工具的实现要点。",
            "最后快速浏览剩余工具的结构。",
            "Next, I'll read the other files.",
        ] {
            assert!(announces_next_action(text));
        }
        assert!(!announces_next_action(
            "Let me know if you need anything else."
        ));
        let summary = check(8, "读文件。", 0);
        assert_eq!(summary["visibleTextChars"], 6);
        assert_eq!(summary["diagnosis"], "possible_progress_only_stop");
        assert!(!summary.to_string().contains("读文件"));
        assert_eq!(
            check(8, "读文件。", 1)["diagnosis"],
            "check_tool_conversion"
        );
        for normal in [
            check(4, "读文件。", 0),
            check(8, "等待授权。", 0),
            check(8, &format!("读{}", "字".repeat(148)), 0),
        ] {
            assert_eq!(normal["diagnosis"], "text_stop_no_published_tools");
        }
    }

    #[test]
    fn debug_capture_split_sse_counts_distinct_calls() {
        let bytes=br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0}]}}]}
data: {"choices":[{"delta":{"tool_calls":[{"index":0},{"index":1}]},"finish_reason":"tool_calls"}]}"#;
        let events = bytes
            .chunks(7)
            .map(|b| Event {
                at_us: 0,
                stage: "downstream".into(),
                data: json!(B64.encode(b)),
            })
            .collect::<Vec<_>>();
        let result = summarize(&events);
        assert_eq!(result["publishedToolCalls"], 2);
        assert_eq!(result["finishReason"], "tool_calls");
    }
}
