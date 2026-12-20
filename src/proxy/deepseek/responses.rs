//! Responses snapshots are independent of mutable Web sessions. Only normalized input
//! items, completed output and account-bound file references survive the request.
use super::{DeepSeekPreparedImage, ProxyError, Value};
use crate::infra::resident_memory::{ResidentMemoryBudget, ResidentMemoryReservation};
use bytes::Bytes;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_RECORD: usize = 4 * 1024 * 1024;
const TTL: Duration = Duration::from_secs(1800);
pub(crate) type Scope = [u8; 32];
type Files = Vec<([u8; 32], String)>;
struct Record {
    owner: Scope,
    id: String,
    created: Instant,
    payload: Box<[u8]>,
    _charge: ResidentMemoryReservation,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Snapshot {
    model: String,
    items: Vec<Value>,
    response: Value,
    files: Files,
    depth: usize,
}
#[derive(Default)]
pub(crate) struct Store(Mutex<VecDeque<std::sync::Arc<Record>>>);

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeepSeekResponses(<redacted>)")
    }
}

fn invalid() -> ProxyError {
    ProxyError::bad_request("Invalid DeepSeek Responses request")
}
fn malformed() -> ProxyError {
    ProxyError::bad_gateway("Invalid DeepSeek Responses terminal")
}
fn unavailable() -> ProxyError {
    ProxyError::not_found("Response not found")
}
impl Store {
    pub(crate) fn sweep(&self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|r| r.created.elapsed() < TTL);
    }

    fn read(&self, owner: Scope, id: &str, delete: bool) -> Result<Snapshot, ProxyError> {
        let mut records = self.0.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| r.created.elapsed() < TTL);
        let i = records
            .iter()
            .position(|r| r.owner == owner && r.id == id)
            .ok_or_else(unavailable)?;
        let record = if delete {
            records.remove(i).ok_or_else(unavailable)?
        } else {
            records[i].clone()
        };
        drop(records);
        serde_json::from_slice(&record.payload).map_err(|_| unavailable())
    }
    pub(crate) fn resource(
        &self,
        owner: Scope,
        id: &str,
        delete: bool,
    ) -> Result<Value, ProxyError> {
        let record = self.read(owner, id, delete)?;
        Ok(if delete {
            json!({"id":id,"object":"response.deleted","deleted":true})
        } else {
            record.response
        })
    }
    fn put(
        &self,
        parent: &ResidentMemoryBudget,
        owner: Scope,
        id: String,
        snapshot: Snapshot,
    ) -> Result<(), ProxyError> {
        let capacity = || ProxyError::upstream_capacity_shed(1);
        let bytes = crate::infra::resident_memory::serialized_json_bytes(&snapshot, MAX_RECORD)
            .ok_or_else(capacity)?;
        let payload = serde_json::to_vec(&snapshot)
            .map_err(|_| malformed())?
            .into_boxed_slice();
        let mut records = self.0.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| r.created.elapsed() < TTL);
        let charge = parent
            .reserve(bytes + id.capacity() + 256)
            .ok_or_else(capacity)?;
        if records.iter().filter(|r| r.owner == owner).count() >= 128 {
            if let Some(i) = records.iter().position(|r| r.owner == owner) {
                records.remove(i);
            }
        }
        while records.len() >= 512
            || records.iter().map(|r| r.payload.len()).sum::<usize>() + bytes > MAX_BYTES
        {
            records.pop_front();
        }
        records.push_back(std::sync::Arc::new(Record {
            owner,
            id,
            created: Instant::now(),
            payload,
            _charge: charge,
        }));
        Ok(())
    }
}

pub(crate) struct Turn {
    owner: Scope,
    id: String,
    parent: Value,
    store: bool,
    model: Option<String>,
    items: Vec<Value>,
    files: Files,
    image_order: Vec<[u8; 32]>,
    depth: usize,
    created_at: u64,
    seq: u64,
    completed: Option<Value>,
}
impl Turn {
    pub(crate) fn begin(owner: Scope, cache: &Store, body: &mut Value) -> Result<Self, ProxyError> {
        let obj = body.as_object_mut().ok_or_else(invalid)?;
        for key in [
            "client_metadata",
            "metadata",
            "prompt_cache_key",
            "prompt_cache_retention",
            "safety_identifier",
            "user",
        ] {
            if let Some(v) = obj.remove(key) {
                if crate::infra::resident_memory::serialized_json_bytes(&v, 16384).is_none() {
                    return Err(invalid());
                }
            }
        }
        if obj.get("background") == Some(&Value::Bool(true))
            || obj.get("conversation").is_some_and(|v| !v.is_null())
        {
            return Err(invalid());
        }
        let store = match obj.remove("store") {
            None => true,
            Some(Value::Bool(b)) => b,
            _ => return Err(invalid()),
        };
        let parent = obj.remove("previous_response_id").unwrap_or(Value::Null);
        let mut items = Vec::new();
        let mut files = Vec::new();
        let mut model = None;
        let mut depth = 1;
        if !parent.is_null() {
            let id = parent
                .as_str()
                .filter(|s| s.starts_with("resp_ds_") && s.len() <= 64)
                .ok_or_else(ProxyError::codex_parent_unavailable)?;
            let prior = cache
                .read(owner, id, false)
                .map_err(|_| ProxyError::codex_parent_unavailable())?;
            depth += prior.depth;
            model = Some(prior.model);
            files = prior.files;
            items = prior.items;
            items.extend(
                prior.response["output"]
                    .as_array()
                    .ok_or_else(malformed)?
                    .iter()
                    .filter(|item| {
                        matches!(
                            item["type"].as_str(),
                            Some("message" | "function_call" | "custom_tool_call")
                        )
                    })
                    .cloned(),
            );
        }
        match obj.remove("input") {
            Some(Value::String(s)) if !s.is_empty() => {
                items.push(json!({"role":"user","content":s}))
            }
            Some(Value::Array(a)) if !a.is_empty() => items.extend(a),
            _ => return Err(invalid()),
        }
        if depth > 128 || items.len() > 1024 {
            return Err(invalid());
        }
        validate_results(&items)?;
        obj.insert("input".into(), Value::Array(items.clone()));
        Ok(Self {
            owner,
            id: format!("resp_ds_{}", uuid::Uuid::new_v4().simple()),
            parent,
            store,
            model,
            items,
            files,
            image_order: Vec::new(),
            depth,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            seq: 0,
            completed: None,
        })
    }

    pub(crate) fn image_offset(&self, model: &str) -> Result<usize, ProxyError> {
        if self.model.as_deref().is_some_and(|m| m != model) {
            return Err(ProxyError::codex_parent_unavailable());
        }
        Ok(self.files.len())
    }

    pub(crate) fn bind(
        &mut self,
        model: &str,
        images: &mut Vec<DeepSeekPreparedImage>,
    ) -> Result<(), ProxyError> {
        self.image_offset(model)?;
        self.model = Some(model.into());
        if self.files.len() + images.len() > crate::proxy::remote_image::MAX_IMAGES_PER_REQUEST {
            return Err(invalid());
        }
        // Replace image blocks before retention. Never persist URLs or base64 data.
        let mut incoming = images.iter();
        for item in &mut self.items {
            let map = item.as_object_mut().ok_or_else(invalid)?;
            map.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "role"
                        | "type"
                        | "content"
                        | "call_id"
                        | "arguments"
                        | "name"
                        | "output"
                        | "input"
                        | "namespace"
                        | "summary"
                        | "id"
                        | "status"
                )
            });
            if item["type"] == "input_image" {
                return Err(invalid());
            }
            for key in ["content", "output"] {
                if let Some(parts) = item.get_mut(key).and_then(Value::as_array_mut) {
                    for part in parts {
                        if part["type"] == "input_image" {
                            let image = incoming.next().ok_or_else(invalid)?;
                            *part = json!({"type":"input_text","text":image.marker});
                        } else if let Some(fields) = part.as_object_mut() {
                            fields.retain(|k, _| matches!(k.as_str(), "type" | "text" | "refusal"));
                        }
                    }
                }
            }
        }
        if incoming.next().is_some() {
            return Err(invalid());
        }
        if self.store
            && crate::infra::resident_memory::serialized_json_bytes(&self.items, MAX_RECORD)
                .is_none()
        {
            return Err(ProxyError::bad_request(
                "DeepSeek response history exceeds 4 MiB",
            ));
        }
        let history = self.files.iter().map(|(digest, id)| DeepSeekPreparedImage {
            bytes: Bytes::new(),
            filename: String::new(),
            mime_type: String::new(),
            sha256: *digest,
            marker: String::new(),
            pixels: 0,
            replay_file: Some(id.clone()),
        });
        images.splice(0..0, history);
        // The upload cache is keyed by digest, but the model sees files in attachment order.
        self.image_order = images.iter().map(|i| i.sha256).collect();
        Ok(())
    }

    fn project(&self, response: &mut Value) -> Result<(), ProxyError> {
        if !response.is_object() {
            return Err(malformed());
        }
        response["id"] = json!(self.id);
        response["created_at"] = json!(self.created_at);
        response["store"] = json!(self.store);
        response["previous_response_id"] = self.parent.clone();
        Ok(())
    }
    pub(crate) fn json(&mut self, bytes: Bytes) -> Result<Bytes, ProxyError> {
        let mut value: Value = serde_json::from_slice(&bytes).map_err(|_| malformed())?;
        self.project(&mut value)?;
        let out = Bytes::from(value.to_string());
        self.completed = Some(value);
        Ok(out)
    }
    // The Messages bridge emits complete SSE frames. Apply the same ID and store
    // policy to created, in_progress and completed, including the final flush.
    pub(crate) fn frames(&mut self, bytes: Bytes) -> Result<Bytes, ProxyError> {
        let mut out = String::new();
        for line in std::str::from_utf8(&bytes)
            .map_err(|_| malformed())?
            .split_inclusive('\n')
        {
            if let Some(data) = line.strip_prefix("data:") {
                if data.trim() == "[DONE]" {
                    out.push_str(line);
                    continue;
                }
                let mut event: Value =
                    serde_json::from_str(data.trim()).map_err(|_| malformed())?;
                if !event.is_object() || self.completed.is_some() {
                    return Err(malformed());
                }
                event["sequence_number"] = json!(self.seq);
                self.seq += 1;
                if let Some(response) = event.get_mut("response") {
                    self.project(response)?;
                }
                match event["type"].as_str() {
                    Some("response.completed") => self.completed = Some(event["response"].clone()),
                    Some("response.failed" | "response.incomplete" | "error") => {
                        return Err(malformed());
                    }
                    _ => {}
                }
                out.push_str("data: ");
                out.push_str(&event.to_string());
                out.push('\n');
            } else {
                out.push_str(line);
            }
        }
        Ok(out.into())
    }
    pub(crate) fn failed(&self) -> Bytes {
        let event = json!({"type":"response.failed","sequence_number":self.seq,"response":{
            "id":self.id,"created_at":self.created_at,"object":"response","model":self.model,
            "status":"failed","output":[],"error":{"code":"server_error","message":"DeepSeek response did not complete"}
        }});
        Bytes::from(format!("event: response.failed\ndata: {event}\n\n"))
    }
    pub(crate) fn finish(
        &mut self,
        cache: &Store,
        budget: &ResidentMemoryBudget,
        files: &BTreeMap<[u8; 32], String>,
    ) -> Result<(), ProxyError> {
        let response = self.completed.take().ok_or_else(malformed)?;
        if response["status"] != "completed" || !response["output"].is_array() {
            return Err(malformed());
        }
        if self.store {
            let snapshot = Snapshot {
                response,
                model: self.model.take().ok_or_else(malformed)?,
                items: std::mem::take(&mut self.items),
                files: self
                    .image_order
                    .iter()
                    .map(|k| files.get(k).map(|v| (*k, v.clone())).ok_or_else(malformed))
                    .collect::<Result<Files, _>>()?,
                depth: self.depth,
            };
            cache.put(budget, self.owner, self.id.clone(), snapshot)?;
        }
        Ok(())
    }
}

fn validate_results(items: &[Value]) -> Result<(), ProxyError> {
    let mut known = BTreeSet::new();
    let mut pending = BTreeSet::new();
    for item in items {
        let id = || {
            item["call_id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .ok_or_else(invalid)
        };
        match item["type"].as_str() {
            Some("function_call" | "custom_tool_call") => {
                let id = id()?;
                if !known.insert(id) {
                    return Err(invalid());
                }
                pending.insert(id);
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                if !pending.remove(id()?) || item.get("output").is_none_or(Value::is_null) {
                    return Err(invalid());
                }
            }
            _ => {}
        }
    }
    if !pending.is_empty() {
        return Err(ProxyError::bad_request(
            "Missing DeepSeek function_call_output",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn answer() -> Bytes {
        Bytes::from_static(br#"{"status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}"#)
    }
    #[test]
    fn parent_snapshot_is_owned_bounded_and_released() {
        let cache = Store::default();
        let budget = ResidentMemoryBudget::new(Some(8192));
        let mut body = json!({"input":"original","instructions":"private","client_metadata":{"key":"ignored"}});
        let mut turn = Turn::begin([1; 32], &cache, &mut body).unwrap();
        turn.bind("model", &mut vec![]).unwrap();
        turn.json(answer()).unwrap();
        turn.finish(&cache, &budget, &BTreeMap::new()).unwrap();
        assert!(cache.resource([2; 32], &turn.id, true).is_err());
        let mut branch = json!({"previous_response_id":turn.id,"input":"child","store":false});
        let mut child = Turn::begin([1; 32], &cache, &mut branch).unwrap();
        assert_eq!(branch["input"].as_array().unwrap().len(), 3);
        assert!(!branch.to_string().contains("private"));
        assert!(child.bind("different", &mut vec![]).is_err());
        child.bind("model", &mut vec![]).unwrap();
        child.json(answer()).unwrap();
        child.finish(&cache, &budget, &BTreeMap::new()).unwrap();
        assert!(cache.resource([1; 32], &child.id, false).is_err());
        assert!(budget.remaining_bytes() < 8192);
        cache.resource([1; 32], &turn.id, true).unwrap();
        assert_eq!(budget.remaining_bytes(), 8192);
        assert!(cache.resource([1; 32], &turn.id, false).is_err());
    }
    #[test]
    fn results_are_complete_unique_and_matched_by_id() {
        let call = json!({"type":"function_call","call_id":"a"});
        let output = json!({"type":"function_call_output","call_id":"a","output":"done"});
        assert!(validate_results(&[call.clone(), output.clone()]).is_ok());
        assert!(validate_results(std::slice::from_ref(&call)).is_err());
        assert!(validate_results(std::slice::from_ref(&output)).is_err());
        assert!(validate_results(&[call, output.clone(), output]).is_err());
    }
    #[test]
    fn premature_or_malformed_terminal_never_saves_a_response() {
        let cache = Store::default();
        let mut turn = Turn::begin([0; 32], &cache, &mut json!({"input":"one"})).unwrap();
        turn.bind("model", &mut vec![]).unwrap();
        assert!(turn
            .frames(Bytes::from_static(
                b"data: {\"type\":\"response.failed\"}\n\n"
            ))
            .is_err());
        assert!(turn
            .finish(&cache, &ResidentMemoryBudget::new(None), &BTreeMap::new())
            .is_err());
        assert!(cache.resource([0; 32], &turn.id, false).is_err());
    }
    #[test]
    fn parent_images_replay_by_owned_file_reference_only() {
        let cache = Store::default();
        let budget = ResidentMemoryBudget::new(None);
        let mut turn=Turn::begin([3;32],&cache,&mut json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"secret-url"}]}]})).unwrap();
        let mut images = vec![DeepSeekPreparedImage {
            bytes: Bytes::from_static(b"bytes"),
            filename: "png".into(),
            mime_type: "image/png".into(),
            sha256: [4; 32],
            marker: "image marker".into(),
            pixels: 1,
            replay_file: None,
        }];
        turn.bind("model", &mut images).unwrap();
        turn.json(answer()).unwrap();
        turn.finish(
            &cache,
            &budget,
            &BTreeMap::from([([4; 32], "file-a".into())]),
        )
        .unwrap();
        let mut body = json!({"input":"followup","previous_response_id":turn.id});
        let mut child = Turn::begin([3; 32], &cache, &mut body).unwrap();
        images.clear();
        child.bind("model", &mut images).unwrap();
        assert!(!body.to_string().contains("secret-url"));
        assert!(body.to_string().contains("image marker"));
        assert_eq!(images[0].replay_file.as_deref(), Some("file-a"));
        assert!(images[0].bytes.is_empty());
        assert_eq!(child.image_offset("model").unwrap(), 1);
        // A lower digest must not move the second image ahead of the first.
        child.image_order.push([1; 32]);
        child.json(answer()).unwrap();
        child
            .finish(
                &cache,
                &budget,
                &BTreeMap::from([([4; 32], "file-a".into()), ([1; 32], "file-b".into())]),
            )
            .unwrap();
        let saved = cache.read([3; 32], &child.id, false).unwrap();
        assert_eq!(saved.files[0].1, "file-a");
        assert_eq!(saved.files[1].1, "file-b");
    }
}
