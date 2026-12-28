//! Stock CLI WS continuations carry only a parent id and an input delta.
//! Never send a synthetic picture id to the upstream or teach the shared
//! previous_response_id cache that a private function is a public tool.
use super::{commentary, Candidate, Cli, Delivery, Hash, Peer, Prepared, Step, SAVE_TTL};
use crate::domain::sharing::previous_response_cache::PreviousResponseCacheScope;
use crate::proxy::request_memory::{
    serialized_json_bytes, RequestMemoryBudget, RequestMemoryComponent,
};
use crate::state::ServerState;
use axum::extract::ws::Message;
use bytes::Bytes;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

const MAX_INPUT: usize = 512 * 1024;

/// Private to one live authenticated downstream. No cross-connection lookup.
#[derive(Default)]
pub(crate) struct Socket {
    peer: Option<Peer>,
    pending: Option<Pending>,
}

struct Pending {
    binding: PreviousResponseCacheScope,
    model: String,
    at: Instant,
    parent: String,
    // An empty prewarm has neither user input nor side effects.
    image: Option<Picture>,
}

struct Picture {
    cli: Cli,
    scope: Hash,
    input: Bytes,
    image_id: String,
    step: Option<Arc<Step>>,
}

impl Socket {
    pub(in crate::proxy) fn new(peer: Option<Peer>) -> Self {
        Self {
            peer,
            pending: None,
        }
    }
    pub(in crate::proxy) fn cli(&self, raw: &Value) -> Option<Cli> {
        let meta = &raw["client_metadata"];
        let cli = self.peer?.turn(meta["x-codex-turn-metadata"].as_str()?)?;
        if meta["turn_id"].as_str()?.parse::<uuid::Uuid>().ok()? != cli.turn {
            return None;
        }
        Some(cli)
    }

    pub(in crate::proxy) fn discard_unconfirmed(&mut self) {
        if self.pending.as_ref().is_some_and(|p| {
            p.parent.is_empty()
                || p.image
                    .as_ref()
                    .and_then(|picture| picture.step.as_ref())
                    .is_some_and(|step| !step.waiting())
        }) {
            self.pending = None;
        }
    }

    pub(in crate::proxy) fn tool_parent(&self, id: &str) -> bool {
        self.pending
            .as_ref()
            .and_then(|p| p.image.as_ref()?.step.as_ref())
            .is_some_and(|step| step.matches_parent(id))
    }

    pub(in crate::proxy) fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.at + SAVE_TTL)
    }

    pub(in crate::proxy) fn clear(&mut self) {
        self.pending = None;
    }

    // Only the exact empty prewarm on this socket can be removed. A real
    // parent still goes through the normal credential-bound cache and ACLs.
    pub(in crate::proxy) fn stage_warmup(
        &mut self,
        binding: &PreviousResponseCacheScope,
        body: &Value,
    ) {
        if self.peer.is_none()
            || body["generate"] != false
            || !body["previous_response_id"].is_null()
            || !body["input"].as_array().is_some_and(Vec::is_empty)
            || !body["tools"].is_null()
            || !body["conversation"].is_null()
            || !body["prompt"].is_null()
        {
            return;
        }
        if let Some(model) = body["model"].as_str() {
            self.pending = Some(Pending {
                binding: binding.clone(),
                model: model.to_owned(),
                at: Instant::now(),
                parent: String::new(),
                image: None,
            });
        }
    }

    pub(in crate::proxy) fn completed_warmup(&mut self, id: Option<String>) {
        if let (Some(pending), Some(parent)) = (
            self.pending
                .as_mut()
                .filter(|p| p.image.is_none() && p.parent.is_empty()),
            id.filter(|id| !id.is_empty() && id.len() <= 512),
        ) {
            pending.parent = parent;
        }
    }

    // Store only a bounded copy of the input declared by this same client,
    // never the generated image or the privately injected function.
    pub(in crate::proxy) fn stage(
        &mut self,
        binding: &PreviousResponseCacheScope,
        original: &Value,
        input: &Value,
        candidate: &Candidate,
        memory: &RequestMemoryBudget,
    ) -> Option<()> {
        let cli = self.cli(original)?;
        if serialized_json_bytes(input) > MAX_INPUT
            || input.as_array()?.iter().any(super::hosted::is_result)
        {
            return None;
        }
        let input = memory
            .retain_bytes(
                RequestMemoryComponent::StreamRetainedState,
                Bytes::from(serde_json::to_vec(input).ok()?),
            )
            .ok()?;
        self.pending = Some(Pending {
            binding: binding.clone(),
            model: original["model"].as_str()?.to_owned(),
            at: Instant::now(),
            parent: String::new(),
            image: Some(Picture {
                cli,
                scope: candidate.scope,
                input,
                image_id: String::new(),
                step: None,
            }),
        });
        Some(())
    }

    pub(in crate::proxy) fn complete(&mut self, events: &[Value]) {
        let Some(pending) = self.pending.as_mut() else {
            return;
        };
        let Some(picture) = pending.image.as_mut() else {
            return;
        };
        let Some(response) = events
            .last()
            .map(|e| &e["response"])
            .filter(|r| r["end_turn"] == false && r["status"] == "completed")
        else {
            self.pending = None;
            return;
        };
        if let (Some(id), Some(image)) = (
            response["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512),
            events
                .first()
                .and_then(|e| e["item"]["id"].as_str())
                .filter(|id| super::valid_id(id)),
        ) {
            pending.at = Instant::now();
            pending.parent = id.to_owned();
            picture.image_id = image.to_owned();
        }
    }

    // Expand before model checks, pricing and usage admission. All controls
    // other than the verified parent and input delta stay on this request.
    pub(in crate::proxy) fn resume(
        &mut self,
        state: &ServerState,
        binding: Option<&PreviousResponseCacheScope>,
        message: &Message,
    ) -> Option<(Message, Option<Delivery>)> {
        let mut pending = self.pending.take()?;
        if pending.parent.is_empty()
            || pending.at.elapsed() >= SAVE_TTL
            || Some(&pending.binding) != binding
        {
            return None;
        }
        let raw = match message {
            Message::Text(t) => t.as_bytes(),
            Message::Binary(b) => b,
            _ => return None,
        };
        let mut frame: Value = serde_json::from_slice(raw).ok()?;
        if frame["type"] != "response.create"
            || frame.get("response").is_some()
            || frame["model"] != pending.model
            || frame["generate"] == false
            || frame["store"] == true
            || frame["background"] == true
            || !frame["conversation"].is_null()
            || !frame["prompt"].is_null()
            || frame.get("tool_choice").is_some_and(|v| v != "auto")
            || crate::proxy::codex_hosted_images::has_image_tool(&frame)
        {
            return None;
        }
        let cli = self.cli(&frame)?;
        let delta = frame["input"].as_array()?;
        if let Some(picture) = &pending.image {
            if picture.cli != cli || !frame["tools"].is_null() && !super::local_file_tools(&frame) {
                return None;
            }
            if let Some(step) = &picture.step {
                // This parent belongs to a real upstream tool call. Leave it
                // intact for the normal cache, ACL and tool-pair checks.
                if delta.len() == 1 && step.matches_parent(frame["previous_response_id"].as_str()?)
                {
                    self.pending = Some(pending);
                }
                return None;
            }
        }
        if frame["previous_response_id"] != pending.parent {
            return None;
        }
        let mut delivery = None;
        if let Some(picture) = &mut pending.image {
            if !delta.is_empty() {
                return None;
            }
            let mut input: Vec<Value> = serde_json::from_slice(&picture.input).ok()?;
            let mut receipts = state.codex_image_saves.0.lock().ok()?;
            let entry = receipts.iter_mut().find(|e| {
                e.scope == picture.scope
                    && e.turn == cli.turn
                    && e.image == picture.image_id
                    && e.step.is_none()
            })?;
            let (summary, first) = entry.handoff(cli, &[])?;
            delivery = first;
            picture.step = entry.step.clone();
            drop(receipts);
            input.push(commentary(summary));
            frame["input"] = Value::Array(input);
            self.pending = Some(pending);
        } else if !delta.last().is_some_and(|m| m["role"] == "user")
            || !super::local_file_tools(&frame)
        {
            return None;
        }
        frame.as_object_mut()?.remove("previous_response_id");
        let message = if matches!(message, Message::Binary(_)) {
            Message::Binary(serde_json::to_vec(&frame).ok()?)
        } else {
            Message::Text(frame.to_string())
        };
        Some((message, delivery))
    }

    /// The shared previous-response cache deliberately keeps only tool pairs.
    /// Restore the original user context on this socket *after* that cache
    /// validated the parent. Never put the private handoff in the shared cache.
    pub(in crate::proxy) fn resume_tools(
        &mut self,
        state: &ServerState,
        binding: &PreviousResponseCacheScope,
        original: &Value,
        body: &mut Value,
    ) -> Option<Prepared> {
        let mut pending = self.pending.take()?;
        let picture = pending.image.as_mut()?;
        let step = picture.step.as_ref()?;
        if &pending.binding != binding
            || pending.at.elapsed() >= SAVE_TTL
            || self.cli(original)? != picture.cli
            || !step.matches_parent(original["previous_response_id"].as_str()?)
            || original["input"].as_array()?.len() != 1
        {
            return None;
        }
        let items = body["input"].as_array_mut()?;
        let start = items.len().checked_sub((step.returns() + 1) * 2)?;
        let mut input: Vec<Value> = serde_json::from_slice(&picture.input).ok()?;
        // The cache may also contain tools from earlier turns. The original
        // input already has those items in their original positions.
        let mut prefix = input.iter();
        for item in &items[..start] {
            let id = item["call_id"].as_str()?;
            prefix.find(|v| v["type"] == item["type"] && v["call_id"] == id)?;
        }
        let mut receipts = state.codex_image_saves.0.lock().ok()?;
        let entry = receipts.iter_mut().find(|e| {
            e.scope == picture.scope
                && e.image == picture.image_id
                && e.step.as_ref().is_some_and(|s| Arc::ptr_eq(s, step))
        })?;
        let (summary, delivery) = entry.handoff(picture.cli, &items[start..])?;
        picture.step = entry.step.clone();
        drop(receipts);
        input.push(commentary(summary));
        input.extend(items.drain(start..));
        *items = input;
        if delivery.is_some() {
            self.pending = Some(pending);
        }
        Some(Prepared {
            delivery,
            continuation: true,
            changed: true,
            ..Prepared::default()
        })
    }
}
