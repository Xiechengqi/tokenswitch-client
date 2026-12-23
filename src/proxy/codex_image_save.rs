//! A stock CLI stores completed image items in its own rollout. Only the CLI
//! can choose to run an authorized local tool. Never emit a client tool call,
//! invent a user message, or treat a model response as proof of a local write.
use super::codex_hosted_images as hosted;
use super::provider_ops::ProviderExecution;
use crate::domain::sharing::capability_intent::{binding_fingerprint, declared_tools};
use crate::domain::usage::store::UsageLogContext;
use crate::state::ServerState;
use axum::http::HeaderMap;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;
mod socket;
mod tools;
pub(super) use socket::Socket;
use tools::Step;

const SAVE_TTL: Duration = Duration::from_secs(300);
const HISTORY_TTL: Duration = Duration::from_secs(3600);
const MAX_RECEIPTS: usize = 128;
const REPLAY_MARGIN: usize = 64 * 1024;

type Hash = [u8; 32];

fn digest(value: &impl serde::Serialize) -> Hash {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, value).expect("serializable CLI identifiers");
    hash.finalize().into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Peer {
    session: Uuid,
    thread: Uuid,
    tui: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Cli {
    session: Uuid,
    thread: Uuid,
    turn: Uuid,
    tui: bool,
}

impl Peer {
    // These are capability hints only. Share authentication, authorization
    // and all metering still happen on every individual request.
    pub(super) fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let header = |name: &str| {
            let mut values = headers.get_all(name).iter();
            let value = values.next()?.to_str().ok()?;
            values.next().is_none().then_some(value)
        };
        let origin = header("originator")?;
        let (product, version) = header("user-agent")?
            .split_whitespace()
            .next()?
            .split_once('/')?;
        if !matches!(origin, "codex_cli_rs" | "codex-tui" | "codex_exec")
            || product != origin
            || semver::Version::parse(version).ok()? < semver::Version::new(0, 177, 4)
        {
            return None;
        }
        Some(Self {
            session: header("session-id")?.parse().ok()?,
            thread: header("thread-id")?.parse().ok()?,
            tui: origin == "codex-tui",
        })
    }

    fn turn(&self, raw: &str) -> Option<Cli> {
        if raw.len() > 16 * 1024 {
            return None;
        }
        let meta: Value = serde_json::from_str(raw).ok()?;
        if meta["request_kind"] != "turn"
            || meta["thread_source"] != "user"
            || !matches!(meta["turn_trigger"].as_str(), Some("exec" | "user"))
            || !matches!(
                meta["sandbox_mode"].as_str(),
                Some("workspace-write" | "danger-full-access")
            )
            || meta["thread_id"].as_str()?.parse::<Uuid>().ok()? != self.thread
            || meta["session_id"].as_str()?.parse::<Uuid>().ok()? != self.session
        {
            return None;
        }
        Some(Cli {
            session: self.session,
            thread: self.thread,
            turn: meta["turn_id"].as_str()?.parse().ok()?,
            tui: self.tui,
        })
    }
}

impl Cli {
    pub(super) fn from_headers(headers: &HeaderMap) -> Option<Self> {
        let mut values = headers.get_all("x-codex-turn-metadata").iter();
        let cli = Peer::from_headers(headers)?.turn(values.next()?.to_str().ok()?)?;
        values.next().is_none().then_some(cli)
    }
}

fn local_file_tools(body: &Value) -> bool {
    fn shell(tool: &Value) -> bool {
        matches!(tool["type"].as_str(), Some("function" | "custom"))
            && matches!(
                tool["name"].as_str(),
                Some("exec_command" | "shell" | "shell_command")
            )
    }
    declared_tools(body).any(|tool| {
        shell(tool)
            || tool["type"] == "local_shell"
            || (tool["type"] == "shell"
                && tool.pointer("/environment/type").and_then(Value::as_str) == Some("local"))
            || (tool["type"] == "namespace"
                && tool["name"] == "functions"
                && tool["tools"].as_array().is_some_and(|tools| {
                    tools.iter().any(|t| {
                        shell(t)
                            || (t["type"] == "custom"
                                && t["name"] == "exec"
                                && t["description"]
                                    .as_str()
                                    .is_some_and(|s| s.contains("exec_command")))
                    })
                }))
    })
}

/// No raw user text, user labels, tools, original pictures or paths are cached.
#[derive(Default)]
pub(crate) struct Receipts(Mutex<VecDeque<Receipt>>);

impl std::fmt::Debug for Receipts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Receipts").finish_non_exhaustive()
    }
}

struct Receipt {
    scope: Hash,
    turn: Uuid,
    user: Hash,
    image: String,
    encoded: Hash,
    original: Original,
    request: String,
    download: bool,
    started: Instant,
    // None until first handoff. Only a matched tool return can replace a
    // claimed step. A dropped response without a completed call is terminal.
    step: Option<Arc<Step>>,
}

pub(super) struct Original {
    sha256: Hash,
    len: usize,
    extension: &'static str,
}

impl Original {
    pub(super) fn new(bytes: &[u8], mime: &str) -> Self {
        Self {
            sha256: Sha256::digest(bytes).into(),
            len: bytes.len(),
            extension: match mime {
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                _ => "png",
            },
        }
    }
}

pub(super) struct Candidate {
    scope: Hash,
    turn: Uuid,
    user: Hash,
    room: usize,
}

impl Candidate {
    pub(super) async fn register(
        self,
        state: &ServerState,
        context: &UsageLogContext,
        item: &Value,
        original: Original,
        download: bool,
    ) -> Option<String> {
        let raw = hosted::completed_result(item)?;
        let request = context.request_id.as_deref()?;
        crate::image_store::chat_scope(
            context.share_id.as_deref()?,
            context.user_email.as_deref()?,
            request,
        )?;
        let image = item["id"].as_str()?;
        if raw.len() > self.room
            || !valid_id(image)
            || !state.can_continue_chat_image(context).await
        {
            return None;
        }
        let entry = Receipt {
            scope: self.scope,
            turn: self.turn,
            user: self.user,
            image: image.to_owned(),
            encoded: Sha256::digest(raw.as_bytes()).into(),
            original,
            request: request.to_owned(),
            download,
            started: Instant::now(),
            step: None,
        };
        let mut all = state.codex_image_saves.0.lock().ok()?;
        all.retain(|v| v.started.elapsed() < HISTORY_TTL);
        if all
            .iter()
            .any(|v| v.scope == self.scope && v.turn == self.turn)
        {
            return None;
        }
        if all.len() >= MAX_RECEIPTS {
            let disposable = all.iter().position(|r| {
                r.started.elapsed() >= SAVE_TTL
                    || r.step
                        .as_ref()
                        .is_some_and(|s| Arc::strong_count(s) == 1 && !s.waiting())
            })?;
            all.remove(disposable);
        }
        let progress = entry.progress();
        all.push_back(entry);
        Some(progress)
    }
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("ig_")
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Receipt {
    fn fallback(&self) -> String {
        if self.download {
            format!(
                "可在 Router 的 Share → 图片中下载原图（最长保留 1 小时）。请求编号 {}",
                self.request
            )
        } else {
            format!("未保留下载副本。请求编号 {}", self.request)
        }
    }

    fn progress(&self) -> String {
        format!(
            "图片已生成，尚未保存到本地。将尝试用 CLI 保存原图，请以核验后的文件路径为准。{}",
            self.fallback()
        )
    }

    fn handoff(&mut self, cli: Cli, tail: &[Value]) -> Option<(String, Option<Delivery>)> {
        if self.turn != cli.turn || self.started.elapsed() >= SAVE_TTL {
            return None;
        }
        let (step, mode) = match &self.step {
            None if tail.is_empty() => {
                tracing::info!(
                    target: "tokenswitch_client::request_audit",
                    event = "codex.image_save.prepared",
                    image_request_id = %self.request,
                    "prepared local image delivery for this CLI turn"
                );
                (Step::default(), Summary::Pending)
            }
            Some(prior) => {
                let (step, mode) = prior.advance(tail, &self.original)?;
                tracing::info!(
                    target: "tokenswitch_client::request_audit",
                    event = "codex.image_save.tool_return",
                    image_request_id = %self.request,
                    tool_returns = step.returns(),
                    readback_report = mode == Summary::Reported,
                    tool_failed = mode == Summary::Stopped,
                    "matched CLI tool result for this image delivery"
                );
                (step, mode)
            }
            _ => return None,
        };
        let step = Arc::new(step);
        self.step = Some(step.clone());
        let delivery = (mode == Summary::Pending).then(|| Delivery {
            step,
            request: self.request.clone(),
            // A second assistant message would replace the model's answer
            // in codex exec --output-last-message. Only the TUI renders both.
            fallback: cli.tui.then(|| self.fallback()),
        });
        Some((self.summary(mode), delivery))
    }

    fn summary(&self, mode: Summary) -> String {
        let file = &self.original;
        let info = format!(
            "Image generated (id {}, {} bytes, SHA-256 {}, format {}).",
            self.image,
            file.len,
            hex::encode(file.sha256),
            file.extension
        );
        if mode == Summary::Stopped {
            return format!(
                "{info} A CLI tool failed or was declined. Do not retry, write or regenerate. \
                 Report that local saving could not be verified. {}",
                self.fallback()
            );
        }
        if mode == Summary::Reported {
            return format!(
                "{info} Check the CLI tool's read-back report below against the original. \
                Do not write or regenerate again. Report the actual file path only if verified."
            );
        }
        if mode == Summary::History {
            // A later user may explicitly request another destination. Keep
            // the provenance and fallback, without repeating the save task.
            return format!(
                "{info} The original may be in this CLI thread's local rollout as an \
                 image_generation_call with that id. {}",
                self.fallback()
            );
        }
        let name = format!("image-{}.{}", &self.image[3..15], file.extension);
        // Keep the download notice in the downstream UI. Including it here
        // has led models to simply repeat it instead of deciding on delivery.
        // Never promote this to developer/user instructions or send shell code.
        format!(
            "{info} The image model has finished. Local file delivery is still pending. \
             This step only copies the existing image byte for byte. No skill, drawing, rendering, \
             editing or image generation code is needed. Before answering I still need to save \
             the original with the CLI's declared local file tools, if authorized. Respect the \
             user's instructions, sandbox and approvals. If local tools, code or file access are \
             prohibited or permission is unclear, skip the operation and explain why. \
             This is a single delivery. Check the following tool results before acting. \
             Listing tools or inspecting files alone does not save the image. If a write was \
             already attempted, only verify its result. Never write twice or retry a denial. \
             Use the user's chosen path or ./{name} in this session's working directory. \
             Read only this thread's own rollout in CODEX_HOME (default ~/.codex), under \
             sessions/YYYY/MM/DD/rollout-*-<CODEX_THREAD_ID>.jsonl. Locally extract only the \
             response_item whose payload is a completed image_generation_call with the exact id above. \
             If the record is still being flushed, wait briefly. Never read other sessions, \
             credentials or configuration. Do not output history or base64, download, or regenerate. \
             Decode result locally, check size and SHA-256. Create missing target directories only \
             if authorized. Write atomically without following symlinks or overwriting files. \
             Reuse identical content or choose a free numbered suffix. Verify the file by reading back \
             its digest. Have the tool print a single JSON line with path, bytes (number) and \
             sha256 (lowercase hex) from that read-back. Report the actual path only after \
             verification. Otherwise explicitly \
             report that local saving did not finish and why. Never claim success from a text reply."
        )
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Summary {
    History,
    Pending,
    Reported,
    Stopped,
}

fn commentary(text: String) -> Value {
    serde_json::json!({"type":"message","role":"assistant","phase":"commentary",
        "content":[{"type":"output_text","text":text}]})
}

/// Tracks one response in a verified handoff. A tool request is never evidence
/// of a successful local write. Do not synthesize a call or retry sampling.
#[derive(Debug)]
pub(super) struct Delivery {
    step: Arc<Step>,
    request: String,
    fallback: Option<String>,
}

impl Delivery {
    pub(super) fn notice(self, terminal: &Value, streamed: &[Value]) -> Option<String> {
        let response = &terminal["response"];
        if terminal["type"] != "response.completed"
            || response["status"] != "completed"
            || !response["error"].is_null()
        {
            return None;
        }
        let output = response["output"].as_array()?;
        if output.len() < streamed.len() {
            return None;
        }
        self.step.observe(response, output, streamed);
        if response["end_turn"] == false {
            return None;
        }
        let mut text = false;
        for item in output.iter().chain(streamed) {
            match item["type"].as_str() {
                Some("reasoning") => {}
                Some("message") if item["role"] == "assistant" => {
                    text |= item["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "output_text"));
                }
                // Fail closed for tools, mixed output and unknown future items.
                _ => return None,
            }
        }
        if !text {
            return None;
        }
        tracing::info!(
            target: "tokenswitch_client::request_audit",
            event = "codex.image_save.text_only",
            image_request_id = %self.request,
            tool_returns = self.step.returns(),
            "image delivery ended without a matching read-back report"
        );
        let reason = if self.step.returns() == 0 {
            "本地保存未执行。模型仅返回文字，未调用 CLI 文件工具。"
        } else {
            "本地保存未核验。未收到路径、大小和 SHA-256 匹配的文件回读结果，请先检查本地文件。"
        };
        Some(format!("{reason}{}", self.fallback?))
    }
}

#[derive(Default)]
pub(super) struct Prepared {
    pub candidate: Option<Candidate>,
    pub delivery: Option<Delivery>,
    pub changed: bool,
    pub continuation: bool,
}

fn progress_matches(message: &Value, entry: &Receipt) -> bool {
    message["role"] == "assistant"
        && message["type"] == "message"
        && message["phase"] == "commentary"
        && message["content"].as_array().is_some_and(|parts| {
            parts.len() == 1
                && parts[0]["type"] == "output_text"
                && parts[0]["text"] == entry.progress()
        })
}

/// Compact only exact bridge echoes. Never substitute uploads, edit inputs,
/// arbitrary history or items from a different binding or user.
pub(super) fn prepare(
    state: &ServerState,
    execution: &ProviderExecution,
    context: &UsageLogContext,
    cli: Cli,
    body: &mut Value,
    room: usize,
) -> Prepared {
    let mut result = Prepared::default();
    let (Some(share), Some(user), Some(model)) = (
        &context.share_id,
        &context.user_email,
        body["model"].as_str(),
    ) else {
        return result;
    };
    let scope = digest(&(
        share,
        user.to_ascii_lowercase(),
        binding_fingerprint(&execution.plan),
        &execution.plan.runtime_fingerprint,
        model,
        cli.session.as_bytes(),
        cli.thread.as_bytes(),
        cli.tui,
    ));
    let tools = local_file_tools(body)
        && body.get("tool_choice").is_none_or(|v| v == "auto")
        && body["generate"] != false
        && body["background"] != true
        && body["store"] != true
        && body["conversation"].is_null()
        && body["prompt"].is_null();
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return result;
    };
    // Use the latest user item, not an unstable serialization of CLI history
    // (reasoning replay, old image compaction and tool ordering can change).
    let user = input.iter().rev().find(|v| v["role"] == "user").map(digest);
    let same_turn = state.codex_image_saves.0.lock().map_or(true, |all| {
        all.iter()
            .any(|e| e.scope == scope && e.turn == cli.turn && e.started.elapsed() < HISTORY_TTL)
    });
    // Only an unambiguous outcome can start delivery. A tool return can
    // continue an existing handoff, never start a new one.
    let mut current_images = 0;
    let mut i = 0;
    while i < input.len() {
        let item = &input[i];
        if item["role"] == "user" {
            current_images = 0;
        }
        if hosted::is_result(item) {
            current_images += 1;
        }
        if !hosted::is_result(item) || item["status"] != "completed" {
            i += 1;
            continue;
        }
        let Some(id) = item["id"].as_str().filter(|id| valid_id(id)) else {
            i += 1;
            continue;
        };
        let Some(raw) = hosted::completed_result(item) else {
            i += 1;
            continue;
        };
        let encoded: Hash = Sha256::digest(raw.as_bytes()).into();
        let Ok(mut all) = state.codex_image_saves.0.lock() else {
            return result;
        };
        let Some(entry) = all.iter_mut().find(|e| {
            e.scope == scope
                && e.image == id
                && e.encoded == encoded
                && e.started.elapsed() < HISTORY_TTL
        }) else {
            i += 1;
            continue;
        };
        let progress = input.get(i + 1).is_some_and(|p| progress_matches(p, entry));
        let eligible = current_images == 1
            && tools
            && Some(entry.user) == user
            && progress
            && input[..i]
                .iter()
                .rev()
                .take_while(|v| v["role"] != "user")
                .all(|v| {
                    v["type"] == "reasoning"
                        || (v["role"] == "assistant" && v["phase"] == "commentary")
                });
        let summary = match eligible
            .then(|| entry.handoff(cli, &input[i + 2..]))
            .flatten()
        {
            Some((summary, delivery)) => {
                result.delivery = delivery;
                summary
            }
            None => entry.summary(Summary::History),
        };
        drop(all);
        input[i] = commentary(summary);
        if progress {
            input.remove(i + 1);
        }
        result.changed = true;
        i += 1;
    }
    result.continuation = same_turn;
    if let Some(user) =
        user.filter(|_| tools && !same_turn && input.last().is_some_and(|v| v["role"] == "user"))
    {
        result.candidate = Some(Candidate {
            scope,
            turn: cli.turn,
            user,
            room: room.saturating_sub(REPLAY_MARGIN),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_chat_bridge_image_save_ends_on_denial_expiry_or_interruption() {
        let cli = Cli {
            session: Uuid::new_v4(),
            thread: Uuid::new_v4(),
            turn: Uuid::new_v4(),
            tui: true,
        };
        let call = json!({"type":"custom_tool_call","name":"exec","input":"text(ALL_TOOLS.map(t=>t.name))","call_id":"c1"});
        let mut result = json!({"type":"custom_tool_call_output","call_id":"c1","output":"ok"});
        let event =
            json!({"type":"response.completed","response":{"status":"completed","output":[call]}});
        for case in ["interrupted", "expired", "denied"] {
            let mut receipt = Receipt {
                scope: Hash::default(),
                user: Hash::default(),
                turn: cli.turn,
                image: format!("ig_{}", Uuid::new_v4().simple()),
                encoded: Hash::default(),
                original: Original::new(b"test", "image/png"),
                request: "req_fixture".into(),
                download: true,
                started: Instant::now(),
                step: None,
            };
            let (_, delivery) = receipt.handoff(cli, &[]).unwrap();
            assert!(receipt.handoff(cli, &[]).is_none());
            if case != "interrupted" {
                assert!(delivery.unwrap().notice(&event, &[]).is_none());
            }
            if case == "expired" {
                receipt.started -= SAVE_TTL;
            }
            if case == "denied" {
                result["is_error"] = json!(true);
                let (message, next) = receipt
                    .handoff(cli, &[call.clone(), result.clone()])
                    .unwrap();
                assert!(next.is_none());
                assert!(message.contains("Do not retry"));
                assert!(!message.contains("CODEX_THREAD_ID"));
                result.as_object_mut().unwrap().remove("is_error");
            }
            assert!(
                receipt
                    .handoff(cli, &[call.clone(), result.clone()])
                    .is_none(),
                "{case}"
            );
        }
    }

    #[test]
    fn codex_chat_bridge_no_notice_for_calls_incomplete_or_ambiguous_turns() {
        let delivery = || Delivery {
            step: Arc::default(),
            request: "req_fixture".into(),
            fallback: Some("未保留下载副本。".into()),
        };
        let text = json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]});
        let mut event =
            json!({"type":"response.completed","response":{"status":"completed","output":[text]}});
        let notice = delivery().notice(&event, &[]).unwrap();
        assert!(notice.contains("未保留下载副本"));
        assert!(!notice.contains("Router"));
        for kind in [
            "function_call",
            "custom_tool_call",
            "local_shell_call",
            "shell_call",
            "unknown",
        ] {
            let tool = json!({"type":kind});
            assert!(delivery()
                .notice(&event, std::slice::from_ref(&tool))
                .is_none());
            let mut mixed = event.clone();
            mixed["response"]["output"]
                .as_array_mut()
                .unwrap()
                .push(tool);
            assert!(delivery().notice(&mixed, &[]).is_none());
        }
        event["response"]["end_turn"] = json!(false);
        assert!(delivery().notice(&event, &[]).is_none());
        event["response"]["end_turn"] = json!(true);
        event["response"]["status"] = json!("incomplete");
        assert!(delivery().notice(&event, &[]).is_none());
    }
}
