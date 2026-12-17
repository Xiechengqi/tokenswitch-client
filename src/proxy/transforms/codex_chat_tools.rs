//! Request-local identities for the Chat -> Codex Responses bridge.
use super::{
    openai_chat_tool_choice_to_responses, openai_chat_tool_to_response_tool,
    openai_tool_arguments_to_string, unwrap_custom_tool_input, HistoricalToolNames,
    ResponsesToolKind, ResponsesToolSpec, TransformError, CHAT_TOOL_NAME_MAX_LEN,
};
use crate::domain::usage::value_pricing::codex_tools::search_variant;
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

fn identity(kind: &str, name: &str) -> Result<ResponsesToolSpec, TransformError> {
    let kind = match kind {
        "custom" => ResponsesToolKind::Custom,
        "function" => ResponsesToolKind::Function,
        _ => return Err(TransformError::new("unsupported Chat tool call type")),
    };
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(TransformError::new(
            "Chat tool name must be nonempty and contain no control characters",
        ));
    }
    Ok(ResponsesToolSpec {
        kind,
        name: name.into(),
        namespace: None,
    })
}

fn descriptor(tool: &Value, legacy: bool) -> Result<(ResponsesToolSpec, &Value), TransformError> {
    let kind = if legacy {
        "function"
    } else {
        tool["type"].as_str().unwrap_or("function")
    };
    let fields = tool.get(kind).unwrap_or(tool);
    Ok((
        identity(kind, fields["name"].as_str().unwrap_or_default())?,
        fields,
    ))
}

#[derive(Clone, Debug, Default)]
pub(in crate::proxy) struct DeclaredChatTools(Option<Arc<BTreeMap<String, ResponsesToolSpec>>>);

impl DeclaredChatTools {
    pub(in crate::proxy) fn original(&self, wire: &str, custom: bool) -> Option<&str> {
        let spec = self.0.as_ref()?.get(wire)?;
        let kind = if custom {
            ResponsesToolKind::Custom
        } else {
            ResponsesToolKind::Function
        };
        (spec.kind == kind).then_some(&spec.name)
    }

    pub(super) fn restore_call(&self, item: &Value) -> Option<Value> {
        let custom = match item["type"].as_str()? {
            "custom_tool_call" if item["namespace"].is_null() => true,
            "function_call" if item["namespace"].is_null() => false,
            _ => return None,
        };
        let name = self.original(item["name"].as_str()?, custom)?;
        let id = item["call_id"].as_str().or_else(|| item["id"].as_str())?;
        Some(if custom {
            json!({"id":id,"type":"custom","custom":{"name":name,"input":item["input"].as_str().unwrap_or_default()}})
        } else {
            json!({"id":id,"type":"function","function":{"name":name,"arguments":openai_tool_arguments_to_string(item.get("arguments"))}})
        })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |names| {
            names.iter().fold(0usize, |n, (wire, spec)| {
                n.saturating_add(std::mem::size_of::<(String, ResponsesToolSpec)>())
                    .saturating_add(3 * std::mem::size_of::<usize>())
                    .saturating_add(wire.capacity())
                    .saturating_add(spec.name.capacity())
            })
        })
    }
}

struct PendingCall {
    kind: ResponsesToolKind,
    name: String,
    explicit: bool,
}

pub(super) fn hosted_chat_tool(tool: &Value) -> bool {
    super::super::codex_hosted_images::is_tool(tool)
        || tool["type"].as_str().is_some_and(|kind| {
            search_variant(kind) || matches!(kind, "file_search" | "code_interpreter")
        })
}

fn search_from_chat_options(options: &Value) -> Result<Value, TransformError> {
    let options = options
        .as_object()
        .ok_or_else(|| TransformError::new("web_search_options must be an object"))?;
    let mut search = json!({"type":"web_search"});
    for (field, value) in options {
        match field.as_str() {
            "search_context_size" if matches!(value.as_str(), Some("low" | "medium" | "high")) => {
                search[field] = value.clone();
            }
            "user_location" if value.is_null() => {}
            "user_location" if value["type"] == "approximate" => {
                let fields = value["approximate"].as_object().ok_or_else(|| {
                    TransformError::new(
                        "web_search_options.user_location.approximate must be an object",
                    )
                })?;
                if !fields.iter().all(|(k, v)| {
                    matches!(k.as_str(), "city" | "country" | "region" | "timezone")
                        && v.is_string()
                }) {
                    return Err(TransformError::new(
                        "unsupported approximate search location",
                    ));
                }
                let mut location = fields.clone();
                location.insert("type".into(), json!("approximate"));
                search[field] = Value::Object(location);
            }
            _ => {
                return Err(TransformError::new(format!(
                    "unsupported web_search_options.{field}"
                )))
            }
        }
    }
    Ok(search)
}

pub(super) struct ChatWireTools {
    names: HistoricalToolNames,
    pub(super) declared: DeclaredChatTools,
    declarations: BTreeSet<ResponsesToolSpec>,
    reserved_ids: HashSet<String>,
    next_id: usize,
    seen: HashSet<String>,
    pending: HashMap<String, PendingCall>,
    batch: BTreeSet<String>,
    batch_by_name: HashMap<String, BTreeSet<String>>,
}

impl ChatWireTools {
    pub(super) fn new(
        input: &Value,
        reserved_ids: HashSet<String>,
    ) -> Result<Self, TransformError> {
        let mut declarations = BTreeSet::new();
        for tool in input["tools"].as_array().into_iter().flatten() {
            if matches!(tool["type"].as_str(), Some("function" | "custom"))
                && !declarations.insert(descriptor(tool, false)?.0)
            {
                return Err(TransformError::new("duplicate Chat tool declaration"));
            }
        }
        let mut identities = declarations.clone();
        for msg in input["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["role"] == "assistant")
        {
            for call in msg["tool_calls"].as_array().into_iter().flatten() {
                identities.insert(descriptor(call, false)?.0);
            }
            if let Some(call) = msg.get("function_call").filter(|v| !v.is_null()) {
                identities.insert(descriptor(call, true)?.0);
            }
        }
        // Pre-reserve valid names before hashing others, with live declarations first.
        let mut active = BTreeMap::new();
        for id in declarations.iter().chain(&identities) {
            if id.name.len() <= CHAT_TOOL_NAME_MAX_LEN
                && id
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            {
                active.entry(id.name.clone()).or_insert_with(|| id.clone());
            }
        }
        let names = HistoricalToolNames::build(identities, active).map_err(TransformError::new)?;
        let inverse = declarations
            .iter()
            .map(|id| {
                (
                    names.get(id).expect("declared alias").to_owned(),
                    id.clone(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let declared = DeclaredChatTools((!inverse.is_empty()).then(|| Arc::new(inverse)));
        Ok(Self {
            names,
            declared,
            declarations,
            reserved_ids,
            next_id: 0,
            seen: Default::default(),
            pending: Default::default(),
            batch: Default::default(),
            batch_by_name: Default::default(),
        })
    }

    pub(super) fn map_declarations(
        &self,
        input: &Value,
        out: &mut Map<String, Value>,
    ) -> Result<(), TransformError> {
        let mut tools = Vec::new();
        for tool in input["tools"].as_array().into_iter().flatten() {
            if hosted_chat_tool(tool) {
                tools.push(tool.clone());
                continue;
            }
            if !matches!(tool["type"].as_str(), Some("function" | "custom")) {
                continue;
            }
            let (id, fields) = descriptor(tool, false)?;
            let mut wire = if id.kind == ResponsesToolKind::Custom {
                let mut result = json!({"type":"custom"});
                for field in ["description", "format"] {
                    if let Some(v) = fields.get(field) {
                        result[field] = v.clone();
                    }
                }
                result
            } else {
                openai_chat_tool_to_response_tool(tool).expect("validated function")
            };
            wire["name"] = Value::from(self.names.get(&id).expect("declared alias"));
            tools.push(wire);
        }
        if let Some(options) = input.get("web_search_options").filter(|v| !v.is_null()) {
            if tools
                .iter()
                .any(|tool| tool["type"].as_str().is_some_and(search_variant))
            {
                return Err(TransformError::new(
                    "declare web search once using tools or web_search_options",
                ));
            }
            tools.push(search_from_chat_options(options)?);
        }
        if !tools.is_empty() {
            out.insert("tools".into(), Value::Array(tools));
        }
        if let Some(choice) = input.get("tool_choice") {
            let mapped = if choice["type"] == "allowed_tools" {
                let allowed = choice.get("allowed_tools").unwrap_or(choice);
                let mode = allowed["mode"]
                    .as_str()
                    .filter(|mode| matches!(*mode, "auto" | "required"))
                    .ok_or_else(|| {
                        TransformError::new("allowed_tools.mode must be auto or required")
                    })?;
                let choices = allowed["tools"]
                    .as_array()
                    .filter(|items| !items.is_empty())
                    .ok_or_else(|| {
                        TransformError::new("allowed_tools.tools must be a nonempty list")
                    })?;
                let choices =
                    choices
                        .iter()
                        .map(|item| {
                            if hosted_chat_tool(item) {
                                if !out.get("tools").and_then(Value::as_array).is_some_and(
                                    |tools| tools.iter().any(|tool| tool["type"] == item["type"]),
                                ) {
                                    return Err(TransformError::new(
                                        "allowed_tools must select a declared tool",
                                    ));
                                }
                                Ok(item.clone())
                            } else {
                                self.named_choice(item)
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                json!({"type":"allowed_tools","mode":mode,"tools":choices})
            } else if matches!(choice["type"].as_str(), Some("function" | "custom")) {
                self.named_choice(choice)?
            } else {
                openai_chat_tool_choice_to_responses(choice)
            };
            out.insert("tool_choice".into(), mapped);
        }
        Ok(())
    }

    fn named_choice(&self, choice: &Value) -> Result<Value, TransformError> {
        let (id, _) = descriptor(choice, false)?;
        if !self.declarations.contains(&id) {
            return Err(TransformError::new(
                "tool_choice must select a declared Chat tool of the same type",
            ));
        }
        Ok(json!({"type":choice["type"],"name":self.names.get(&id)}))
    }

    pub(super) fn start_batch(&mut self) {
        self.batch.clear();
        self.batch_by_name.clear();
    }

    pub(super) fn call(&mut self, call: &Value, legacy: bool) -> Result<Value, TransformError> {
        let (mut spec, fields) = descriptor(call, legacy)?;
        // Some Chat clients re-encode a returned custom call as a function. Its
        // declaration is authoritative only if there is no function of the same name.
        let mut wrapped_custom = false;
        if spec.kind == ResponsesToolKind::Function && !self.declarations.contains(&spec) {
            let custom = ResponsesToolSpec {
                kind: ResponsesToolKind::Custom,
                ..spec.clone()
            };
            if self.declarations.contains(&custom) {
                spec = custom;
                wrapped_custom = true;
            }
        }
        let wire = self.names.get(&spec).expect("history alias");
        if call
            .get("id")
            .is_some_and(|id| !id.is_null() && !id.is_string())
        {
            return Err(TransformError::new("Chat tool call id must be a string"));
        }
        let explicit = call["id"].as_str().filter(|s| !s.is_empty());
        let id = match explicit {
            Some(id) => id.to_owned(),
            None => loop {
                let next = format!("call_{}", self.next_id);
                self.next_id += 1;
                if self.reserved_ids.insert(next.clone()) {
                    break next;
                }
            },
        };
        if !self.seen.insert(id.clone()) {
            return Err(TransformError::new("duplicate Chat tool call id"));
        }
        let item_id = format!(
            "{}_{}",
            if spec.kind == ResponsesToolKind::Custom {
                "ctc"
            } else {
                "fc"
            },
            id
        );
        let item = if spec.kind == ResponsesToolKind::Custom {
            let raw =
                if wrapped_custom {
                    unwrap_custom_tool_input(fields["arguments"].as_str().ok_or_else(|| {
                        TransformError::new("custom tool arguments must be a string")
                    })?)
                } else {
                    fields["input"]
                        .as_str()
                        .ok_or_else(|| TransformError::new("custom tool input must be a string"))?
                        .into()
                };
            json!({"type":"custom_tool_call","id":item_id,"status":"completed","call_id":id,"name":wire,"input":raw})
        } else {
            json!({"type":"function_call","id":item_id,"status":"completed","call_id":id,"name":wire,"arguments":openai_tool_arguments_to_string(fields.get("arguments"))})
        };
        self.batch.insert(id.clone());
        self.batch_by_name
            .entry(spec.name.clone())
            .or_default()
            .insert(id.clone());
        self.pending.insert(
            id,
            PendingCall {
                kind: spec.kind,
                name: spec.name,
                explicit: explicit.is_some(),
            },
        );
        Ok(item)
    }

    pub(super) fn result(
        &mut self,
        message: &Value,
    ) -> Result<(String, &'static str), TransformError> {
        if message
            .get("tool_call_id")
            .is_some_and(|id| !id.is_null() && !id.is_string())
        {
            return Err(TransformError::new("tool_call_id must be a string"));
        }
        let id = if let Some(id) = message["tool_call_id"].as_str().filter(|id| !id.is_empty()) {
            if !self
                .pending
                .get(id)
                .is_some_and(|p| p.explicit || self.batch.contains(id))
            {
                return Err(TransformError::new(
                    "tool_call_id does not identify an unresolved Chat tool call",
                ));
            }
            id.to_owned()
        } else {
            let candidates = match (message["role"].as_str(), message["name"].as_str()) {
                (Some("function"), Some(name)) => self.batch_by_name.get(name),
                _ => Some(&self.batch),
            };
            candidates
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first())
                .cloned()
                .ok_or_else(|| TransformError::new(
                    "missing tool_call_id requires one matching unresolved call in the current assistant batch",
                ))?
        };
        let call = self.pending.remove(&id).expect("matched pending call");
        self.batch.remove(&id);
        if let Some(named) = self.batch_by_name.get_mut(&call.name) {
            named.remove(&id);
        }
        Ok((
            id,
            if call.kind == ResponsesToolKind::Custom {
                "custom_tool_call_output"
            } else {
                "function_call_output"
            },
        ))
    }
}
