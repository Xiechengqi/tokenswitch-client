use crate::proxy::ProxyError;
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const MAX_TOOL_SCHEMA_BYTES: usize = 512 * 1024;
pub(crate) const MAX_TOOL_CALLS: usize = 64;
const MAX_TOOL_NAME_BYTES: usize = 128;

static TOOL_CALL_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Default)]
pub(crate) struct DeepSeekToolContract {
    pub(crate) nonce: String,
    pub(crate) required: bool,
    pub(crate) single: bool,
    pub(crate) validators:
        std::collections::BTreeMap<String, std::sync::Arc<jsonschema::Validator>>,
    pub(crate) allowed_names: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeepSeekToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

pub(crate) fn next_tool_call_id() -> String {
    let counter = TOOL_CALL_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("toolu_deepseek_{counter}")
}

pub(crate) fn random_nonce() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// A tool nonce that stays fixed for one client conversation so the prompt
/// prefix (and therefore the incremental upstream prompt) is stable between
/// turns. It is keyed by a per-process secret, so prompt content cannot predict
/// it, and it changes whenever any conversation identity component changes.
pub(crate) fn conversation_nonce(parts: &[&str]) -> String {
    use hmac::{Hmac, Mac};
    static PROCESS_KEY: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let key = PROCESS_KEY.get_or_init(|| {
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        key
    });
    let mut mac =
        <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("HMAC accepts a 32-byte key");
    mac.update(b"tokenswitch-client:deepseek-tool-nonce:v1\0");
    for part in parts {
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part.as_bytes());
    }
    hex::encode(&mac.finalize().into_bytes()[..24])
}

pub(crate) fn prepare_tool_contract(
    tools: Option<&Value>,
    tool_choice: Option<&Value>,
    nonce: Option<&str>,
) -> Result<(Option<String>, Option<DeepSeekToolContract>, bool), ProxyError> {
    let Some(tools) = tools.and_then(Value::as_array) else {
        return Ok((None, None, false));
    };
    if tools.len() > MAX_TOOL_CALLS {
        return Err(ProxyError::bad_request("DeepSeek tool count exceeds 64"));
    }

    let choice_type = tool_choice
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let forced_tool_name = if choice_type == "tool" {
        let name = tool_choice
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or_else(|| ProxyError::bad_request("tool_choice type=tool requires a tool name"))?;
        Some(name.to_string())
    } else {
        None
    };

    let nonce = nonce
        .map(str::trim)
        .filter(|nonce| !nonce.is_empty())
        .map_or_else(random_nonce, str::to_string);
    let mut definitions = Vec::new();
    let mut names = BTreeSet::new();
    let mut web_search = false;
    let mut schema_bytes = 0usize;
    for tool in tools {
        if tool
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.starts_with("web_search"))
        {
            web_search = true;
            continue;
        }
        let Some(name) = tool.get("name").and_then(Value::as_str).map(str::trim) else {
            return Err(ProxyError::bad_request(
                "DeepSeek client tool is missing a name",
            ));
        };
        if name.is_empty() || name.len() > MAX_TOOL_NAME_BYTES || !names.insert(name.to_string()) {
            return Err(ProxyError::bad_request(
                "DeepSeek client tool name is invalid or duplicated",
            ));
        }
        let input_schema = tool
            .get("input_schema")
            .cloned()
            .unwrap_or_else(|| json!({"type":"object"}));
        if !input_schema.is_object() {
            return Err(ProxyError::bad_request(
                "DeepSeek tool input_schema must be an object",
            ));
        }
        let definition = json!({
            "name": name,
            "description": tool.get("description").and_then(Value::as_str).unwrap_or(""),
            "input_schema": input_schema
        });
        schema_bytes = schema_bytes.saturating_add(definition.to_string().len());
        if schema_bytes > MAX_TOOL_SCHEMA_BYTES {
            return Err(ProxyError::bad_request(
                "DeepSeek tool schemas exceed 512 KiB",
            ));
        }
        definitions.push(definition);
    }

    if choice_type == "none" || definitions.is_empty() {
        return Ok((None, None, web_search));
    }

    if let Some(forced) = forced_tool_name.as_deref() {
        if !names.contains(forced) {
            return Err(ProxyError::bad_request(format!(
                "tool_choice references unknown tool: {forced}"
            )));
        }
        names.retain(|n| n == forced);
        definitions.retain(|d| d.get("name").and_then(Value::as_str) == Some(forced));
    }

    let choice_instruction = match choice_type {
        "any" => "\nYou MUST call at least one of the listed tools in your response.",
        "tool" => "\nYou MUST call the listed tool in your response.",
        _ => "",
    };

    let prompt = format!(
        "You may call only the tools below. To call one or more tools, output a single exact DSML block with no markdown fence:\n\
<|DSML|tool_calls nonce=\"{nonce}\">\n\
<|DSML|invoke name=\"tool_name\">\n\
<|DSML|parameter name=\"param_name\" string=\"true\"><![CDATA[value]]></|DSML|parameter>\n\
</|DSML|invoke>\n\
</|DSML|tool_calls>\n\
Rules: tool name must be listed, nonce must match \"{nonce}\" exactly, wrap string parameter values in CDATA when they contain code/XML/quotes, and use string=\"false\" with valid JSON for numbers/booleans/arrays/objects.{choice_instruction}\n\
Tools:\n{}",
        serde_json::to_string(&definitions)
            .map_err(|error| ProxyError::bad_gateway(error.to_string()))?
    );
    Ok((
        Some(prompt),
        Some(DeepSeekToolContract {
            nonce,
            allowed_names: names,
            required: matches!(choice_type, "any" | "tool"),
            single: tool_choice.is_some_and(|choice| choice["disable_parallel_tool_use"] == true),
            validators: Default::default(),
        }),
        web_search,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolBlockKind {
    Dsml,
    LegacyTool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ToolBlockSpan {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) kind: ToolBlockKind,
}

pub(crate) fn find_next_tool_start(text: &str, from: usize) -> Option<(usize, ToolBlockKind)> {
    let dsml = find_dsml_open_tag(text, from, &["tool_calls", "tool_call", "calls"])
        .map(|(start, _, _, _)| (start, ToolBlockKind::Dsml));
    let legacy = text[from..]
        .find("<tool>")
        .map(|rel| (from + rel, ToolBlockKind::LegacyTool));
    match (dsml, legacy) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub(crate) fn find_tool_block_span(text: &str, from: usize) -> Option<ToolBlockSpan> {
    let (start, kind) = find_next_tool_start(text, from)?;
    match kind {
        ToolBlockKind::LegacyTool => {
            let body_start = start + "<tool>".len();
            let close_rel = find_skipping_cdata(&text[body_start..], "</tool>")?;
            Some(ToolBlockSpan {
                start,
                end: body_start + close_rel + "</tool>".len(),
                kind,
            })
        }
        ToolBlockKind::Dsml => {
            let (_, open_end, tag_name, _) =
                find_dsml_open_tag(text, start, &["tool_calls", "tool_call", "calls"])?;
            let (_, close_end) = find_dsml_close_tag(text, open_end, tag_name)?;
            Some(ToolBlockSpan {
                start,
                end: close_end,
                kind,
            })
        }
    }
}

pub(crate) fn parse_tool_calls(
    text: &str,
    contract: &DeepSeekToolContract,
) -> Result<(String, Vec<DeepSeekToolCall>), ProxyError> {
    let mut cursor = 0usize;
    let mut cleaned = String::new();
    let mut calls = Vec::new();

    while let Some((start, kind)) = find_next_tool_start(text, cursor) {
        cleaned.push_str(&text[cursor..start]);
        match kind {
            ToolBlockKind::LegacyTool => {
                let body_start = start + "<tool>".len();
                let Some(end_rel) = find_skipping_cdata(&text[body_start..], "</tool>") else {
                    return Err(ProxyError::bad_gateway("DeepSeek tool block is not closed"));
                };
                let end = body_start + end_rel;
                let call = parse_legacy_tool_json(text[body_start..end].trim(), contract)?;
                calls.push(call);
                if calls.len() > MAX_TOOL_CALLS {
                    return Err(ProxyError::bad_gateway(
                        "DeepSeek returned more than 64 tool calls",
                    ));
                }
                cursor = end + "</tool>".len();
            }
            ToolBlockKind::Dsml => {
                let (_, open_end, tag_name, attrs) =
                    find_dsml_open_tag(text, start, &["tool_calls", "tool_call", "calls"])
                        .ok_or_else(|| {
                            ProxyError::bad_gateway("DeepSeek DSML tool_calls tag is malformed")
                        })?;
                let Some((close_start, close_end)) = find_dsml_close_tag(text, open_end, tag_name)
                else {
                    return Err(ProxyError::bad_gateway(
                        "DeepSeek DSML tool_calls block is not closed",
                    ));
                };
                let wrapper_nonce = extract_attr(attrs, "nonce");
                let inner = &text[open_end..close_start];
                let parsed = parse_dsml_invokes(inner, wrapper_nonce.as_deref(), contract)?;
                if parsed.is_empty() {
                    return Err(ProxyError::bad_gateway(
                        "DeepSeek DSML tool_calls block contains no invoke elements",
                    ));
                }
                calls.extend(parsed);
                if calls.len() > MAX_TOOL_CALLS {
                    return Err(ProxyError::bad_gateway(
                        "DeepSeek returned more than 64 tool calls",
                    ));
                }
                cursor = close_end;
            }
        }
    }

    cleaned.push_str(&text[cursor..]);
    if has_stray_tool_markup(&cleaned) {
        return Err(ProxyError::bad_gateway(
            "DeepSeek returned a non-canonical tool wrapper",
        ));
    }
    contract.validate_batch(&calls, 0)?;
    Ok((cleaned.trim().to_string(), calls))
}

fn has_stray_tool_markup(text: &str) -> bool {
    text.contains("<tool") || text.contains("</tool") || contains_dsml_marker(text)
}

fn contains_dsml_marker(text: &str) -> bool {
    let mut i = 0;
    while let Some(rel) = text[i..].find('<') {
        let pos = i + rel;
        let rest = &text[pos + 1..];
        let rest = rest.strip_prefix('/').unwrap_or(rest);
        let pipes = count_leading_pipes(rest);
        if pipes > 0 && rest[pipes..].starts_with("DSML") {
            return true;
        }
        i = pos + 1;
    }
    false
}

fn parse_legacy_tool_json(
    raw: &str,
    contract: &DeepSeekToolContract,
) -> Result<DeepSeekToolCall, ProxyError> {
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        ProxyError::bad_gateway(format!("DeepSeek tool JSON is invalid: {error}"))
    })?;
    let object = value
        .as_object()
        .ok_or_else(|| ProxyError::bad_gateway("DeepSeek tool block must be a JSON object"))?;
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| contract.allowed_names.contains(*name))
        .ok_or_else(|| ProxyError::bad_gateway("DeepSeek returned an unknown tool name"))?;
    if object.get("_nonce").and_then(Value::as_str) != Some(contract.nonce.as_str()) {
        return Err(ProxyError::bad_gateway(
            "DeepSeek tool nonce does not match the request",
        ));
    }
    let arguments = object
        .get("arguments")
        .filter(|arguments| arguments.is_object())
        .cloned()
        .ok_or_else(|| ProxyError::bad_gateway("DeepSeek tool arguments must be an object"))?;
    Ok(DeepSeekToolCall {
        id: next_tool_call_id(),
        name: name.to_string(),
        arguments,
    })
}

fn parse_dsml_invokes(
    inner: &str,
    wrapper_nonce: Option<&str>,
    contract: &DeepSeekToolContract,
) -> Result<Vec<DeepSeekToolCall>, ProxyError> {
    let mut cursor = 0usize;
    let mut calls = Vec::new();
    while let Some((_, open_end, tag_name, attrs)) =
        find_dsml_or_plain_open_tag(inner, cursor, &["invoke"])
    {
        let Some((close_start, close_end)) =
            find_dsml_or_plain_close_tag(inner, open_end, tag_name)
        else {
            return Err(ProxyError::bad_gateway(
                "DeepSeek DSML invoke element is not closed",
            ));
        };
        let name = extract_attr(attrs, "name")
            .map(|value| value.trim().to_string())
            .filter(|name| contract.allowed_names.contains(name))
            .ok_or_else(|| ProxyError::bad_gateway("DeepSeek returned an unknown tool name"))?;
        let invoke_nonce = extract_attr(attrs, "nonce");
        let (arguments, param_nonce) = parse_dsml_parameters(&inner[open_end..close_start])?;
        let effective_nonce = wrapper_nonce
            .or(invoke_nonce.as_deref())
            .or(param_nonce.as_deref());
        if effective_nonce != Some(contract.nonce.as_str()) {
            return Err(ProxyError::bad_gateway(
                "DeepSeek tool nonce does not match the request",
            ));
        }
        calls.push(DeepSeekToolCall {
            id: next_tool_call_id(),
            name,
            arguments: Value::Object(arguments),
        });
        cursor = close_end;
    }
    Ok(calls)
}

fn parse_dsml_parameters(body: &str) -> Result<(Map<String, Value>, Option<String>), ProxyError> {
    let mut cursor = 0usize;
    let mut args = Map::new();
    let mut param_nonce = None;
    while let Some((_, open_end, tag_name, attrs)) =
        find_dsml_or_plain_open_tag(body, cursor, &["parameter"])
    {
        let Some((close_start, close_end)) = find_dsml_or_plain_close_tag(body, open_end, tag_name)
        else {
            return Err(ProxyError::bad_gateway(
                "DeepSeek DSML parameter element is not closed",
            ));
        };
        let param_name = extract_attr(attrs, "name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ProxyError::bad_gateway("DeepSeek DSML parameter is missing name attribute")
            })?;
        let is_string = extract_attr(attrs, "string")
            .map(|s| s.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let raw_content = unwrap_cdata(&body[open_end..close_start]);
        if param_name == "_nonce" {
            param_nonce = Some(raw_content.trim().to_string());
        } else {
            let value = if is_string {
                Value::String(raw_content)
            } else if extract_attr(attrs, "string").is_some_and(|s| s.eq_ignore_ascii_case("false"))
            {
                serde_json::from_str(raw_content.trim())
                    .map_err(|_| ProxyError::bad_gateway("Invalid DeepSeek JSON tool parameter"))?
            } else {
                serde_json::from_str::<Value>(raw_content.trim())
                    .unwrap_or(Value::String(raw_content))
            };
            if args.insert(param_name, value).is_some() {
                return Err(ProxyError::bad_gateway("Duplicate DeepSeek tool parameter"));
            }
        }
        cursor = close_end;
    }
    Ok((args, param_nonce))
}

/// Accepts one CDATA section or adjacent sections produced by the standard
/// `]]]]><![CDATA[>` escape for values that contain `]]>`.
fn unwrap_cdata(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut rest = trimmed;
    let mut joined = String::new();
    let mut sections = 0usize;
    while let Some(after_open) = rest.strip_prefix("<![CDATA[") {
        let Some(close) = after_open.find("]]>") else {
            return raw.to_string();
        };
        joined.push_str(&after_open[..close]);
        rest = &after_open[close + "]]>".len()..];
        sections += 1;
    }
    if sections > 0 && rest.is_empty() {
        joined
    } else {
        raw.to_string()
    }
}

fn cdata(value: &str) -> String {
    format!("<![CDATA[{}]]>", value.replace("]]>", "]]]]><![CDATA[>"))
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Replays prior assistant tool calls in the same DSML contract the model is
/// asked to produce, so history never teaches a second wire format.
pub(crate) fn format_dsml_tool_calls(calls: &[(String, Value)], nonce: Option<&str>) -> String {
    let mut out = match nonce {
        Some(nonce) => format!("<|DSML|tool_calls nonce=\"{}\">\n", escape_attr(nonce)),
        None => "<|DSML|tool_calls>\n".to_string(),
    };
    for (name, input) in calls {
        out.push_str(&format!("<|DSML|invoke name=\"{}\">\n", escape_attr(name)));
        let params: Vec<(String, &Value)> = match input {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Null => Vec::new(),
            other => vec![("input".to_string(), other)],
        };
        for (key, value) in params {
            match value {
                Value::String(text) => out.push_str(&format!(
                    "<|DSML|parameter name=\"{}\" string=\"true\">{}</|DSML|parameter>\n",
                    escape_attr(&key),
                    cdata(text)
                )),
                other => out.push_str(&format!(
                    "<|DSML|parameter name=\"{}\" string=\"false\">{}</|DSML|parameter>\n",
                    escape_attr(&key),
                    cdata(&other.to_string())
                )),
            }
        }
        out.push_str("</|DSML|invoke>\n");
    }
    out.push_str("</|DSML|tool_calls>");
    out
}

fn extract_attr(attrs: &str, key: &str) -> Option<String> {
    let mut i = 0;
    let bytes = attrs.as_bytes();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            val
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &attrs[val_start..i]
        };
        if name == key {
            return Some(unescape_attr(value));
        }
    }
    None
}

fn unescape_attr(value: &str) -> String {
    if !value.contains('&') {
        return value.to_string();
    }
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn count_leading_pipes(text: &str) -> usize {
    let mut len = 0;
    for ch in text.chars() {
        if ch == '|' || ch == '｜' {
            len += ch.len_utf8();
        } else {
            break;
        }
    }
    len
}

fn match_dsml_prefix(text: &str) -> Option<usize> {
    let p1 = count_leading_pipes(text);
    if p1 == 0 {
        return None;
    }
    let after_p1 = &text[p1..];
    if !after_p1.starts_with("DSML") {
        return None;
    }
    let after_dsml = &after_p1["DSML".len()..];
    let p2 = count_leading_pipes(after_dsml);
    if p2 == 0 {
        return None;
    }
    Some(p1 + "DSML".len() + p2)
}

fn find_dsml_open_tag<'a>(
    text: &'a str,
    from: usize,
    allowed_tags: &[&'static str],
) -> Option<(usize, usize, &'static str, &'a str)> {
    let mut i = from;
    while i < text.len() {
        if text[i..].starts_with("<![CDATA[") {
            if let Some(end) = text[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            return None;
        }
        let rel = text[i..].find('<')?;
        let pos = i + rel;
        if text[pos..].starts_with("<![CDATA[") {
            i = pos;
            continue;
        }
        if let Some(prefix_len) = match_dsml_prefix(&text[pos + 1..]) {
            let tag_start = pos + 1 + prefix_len;
            for &tag in allowed_tags {
                if let Some(after_tag) = text[tag_start..].strip_prefix(tag) {
                    if after_tag.starts_with('>')
                        || after_tag.starts_with(|c: char| c.is_ascii_whitespace())
                    {
                        if let Some(gt_rel) = after_tag.find('>') {
                            let attrs = &after_tag[..gt_rel];
                            let open_end = tag_start + tag.len() + gt_rel + 1;
                            return Some((pos, open_end, tag, attrs));
                        }
                    }
                }
            }
        }
        i = pos + 1;
    }
    None
}

fn find_dsml_or_plain_open_tag<'a>(
    text: &'a str,
    from: usize,
    allowed_tags: &[&'static str],
) -> Option<(usize, usize, &'static str, &'a str)> {
    let mut i = from;
    while i < text.len() {
        if text[i..].starts_with("<![CDATA[") {
            if let Some(end) = text[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            return None;
        }
        let rel = text[i..].find('<')?;
        let pos = i + rel;
        if text[pos..].starts_with("<![CDATA[") {
            i = pos;
            continue;
        }
        let after_lt = &text[pos + 1..];
        let tag_offset = match_dsml_prefix(after_lt).unwrap_or(0);
        let tag_start = pos + 1 + tag_offset;
        for &tag in allowed_tags {
            if let Some(after_tag) = text[tag_start..].strip_prefix(tag) {
                if after_tag.starts_with('>')
                    || after_tag.starts_with(|c: char| c.is_ascii_whitespace())
                {
                    if let Some(gt_rel) = after_tag.find('>') {
                        let attrs = &after_tag[..gt_rel];
                        let open_end = tag_start + tag.len() + gt_rel + 1;
                        return Some((pos, open_end, tag, attrs));
                    }
                }
            }
        }
        i = pos + 1;
    }
    None
}

fn find_dsml_close_tag(text: &str, from: usize, tag: &str) -> Option<(usize, usize)> {
    let mut i = from;
    while i < text.len() {
        if text[i..].starts_with("<![CDATA[") {
            if let Some(end) = text[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            return None;
        }
        let rel = text[i..].find("</")?;
        let pos = i + rel;
        if let Some(cdata_rel) = text[i..pos].find("<![CDATA[") {
            i += cdata_rel;
            continue;
        }
        if let Some(prefix_len) = match_dsml_prefix(&text[pos + 2..]) {
            let tag_start = pos + 2 + prefix_len;
            if let Some(after_tag) = text[tag_start..].strip_prefix(tag) {
                let trimmed = after_tag.trim_start();
                if trimmed.starts_with('>') {
                    let ws_len = after_tag.len() - trimmed.len();
                    return Some((pos, tag_start + tag.len() + ws_len + 1));
                }
            }
        }
        i = pos + 2;
    }
    None
}

fn find_dsml_or_plain_close_tag(text: &str, from: usize, tag: &str) -> Option<(usize, usize)> {
    let mut i = from;
    while i < text.len() {
        if text[i..].starts_with("<![CDATA[") {
            if let Some(end) = text[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            return None;
        }
        let rel = text[i..].find("</")?;
        let pos = i + rel;
        if let Some(cdata_rel) = text[i..pos].find("<![CDATA[") {
            i += cdata_rel;
            continue;
        }
        let after_slash = &text[pos + 2..];
        let tag_offset = match_dsml_prefix(after_slash).unwrap_or(0);
        let tag_start = pos + 2 + tag_offset;
        if let Some(after_tag) = text[tag_start..].strip_prefix(tag) {
            let trimmed = after_tag.trim_start();
            if trimmed.starts_with('>') {
                let ws_len = after_tag.len() - trimmed.len();
                return Some((pos, tag_start + tag.len() + ws_len + 1));
            }
        }
        i = pos + 2;
    }
    None
}

fn find_skipping_cdata(text: &str, needle: &str) -> Option<usize> {
    let mut i = 0;
    while i < text.len() {
        if text[i..].starts_with("<![CDATA[") {
            if let Some(end) = text[i + 9..].find("]]>") {
                i = i + 9 + end + 3;
                continue;
            }
            return None;
        }
        if text[i..].starts_with(needle) {
            return Some(i);
        }
        let ch = text[i..].chars().next()?;
        i += ch.len_utf8();
    }
    None
}

/// Returns the byte index in `text` before which all text is guaranteed NOT to
/// be the start of a DSML or `<tool>` block (even across chunk boundaries).
pub(crate) fn safe_flush_boundary(text: &str) -> usize {
    let mut i = 0;
    while let Some(rel) = text[i..].find('<') {
        let pos = i + rel;
        let tail = &text[pos..];
        if could_be_tool_start(tail) {
            return pos;
        }
        i = pos + 1;
    }
    text.len()
}

fn could_be_tool_start(tail: &str) -> bool {
    if !tail.starts_with('<') {
        return false;
    }
    let after = &tail[1..];
    if after.is_empty() {
        return true;
    }
    // Check legacy `<tool>` prefix
    if "<tool>".starts_with(tail) || tail.starts_with("<tool>") {
        return true;
    }
    // Check DSML `<[|｜]+DSML[|｜]+(tool_calls|tool_call|calls)`
    let p1 = count_leading_pipes(after);
    if p1 == 0 {
        return false;
    }
    let after_p1 = &after[p1..];
    if after_p1.is_empty() {
        return true;
    }
    if "DSML".starts_with(after_p1) {
        return true;
    }
    let Some(after_dsml) = after_p1.strip_prefix("DSML") else {
        return false;
    };
    if after_dsml.is_empty() {
        return true;
    }
    let p2 = count_leading_pipes(after_dsml);
    if p2 == 0 {
        return false;
    }
    let after_p2 = &after_dsml[p2..];
    if after_p2.is_empty() {
        return true;
    }
    for tag in ["tool_calls", "tool_call", "calls"] {
        if tag.starts_with(after_p2) || after_p2.starts_with(tag) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_nonce_is_stable_per_identity_and_distinct_across_identities() {
        let a = conversation_nonce(&["share", "user", "session-a"]);
        assert_eq!(a, conversation_nonce(&["share", "user", "session-a"]));
        assert_ne!(a, conversation_nonce(&["share", "user", "session-b"]));
        // Length prefixes keep component boundaries unambiguous.
        assert_ne!(
            conversation_nonce(&["ab", "c"]),
            conversation_nonce(&["a", "bc"])
        );
        assert_eq!(a.len(), 48);
    }

    #[test]
    fn history_dsml_round_trips_through_the_parser_including_cdata_terminators() {
        let contract = DeepSeekToolContract {
            nonce: "n-hist".to_string(),
            allowed_names: BTreeSet::from(["write_file".to_string()]),
            ..Default::default()
        };
        let input = json!({
            "path": "a\"b.rs",
            "content": "x ]]> y </|DSML|tool_calls> z",
            "line": 7,
            "flags": {"force": true}
        });
        let block =
            format_dsml_tool_calls(&[("write_file".to_string(), input.clone())], Some("n-hist"));
        let (text, calls) = parse_tool_calls(&format!("before {block} after"), &contract).unwrap();
        assert_eq!(text, "before  after");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].arguments, input);
    }

    #[test]
    fn dsml_parser_handles_fullwidth_repeated_pipes_cdata_and_types() {
        let contract = DeepSeekToolContract {
            nonce: "nonce-xyz".to_string(),
            allowed_names: BTreeSet::from(["write_file".to_string()]),
            ..Default::default()
        };
        let text = concat!(
            "Intro text\n",
            "<｜｜DSML｜｜tool_calls nonce=\"nonce-xyz\">\n",
            "<｜DSML｜invoke name=\"write_file\">\n",
            "<｜DSML｜parameter name=\"path\" string=\"true\">src/a.rs</｜DSML｜parameter>\n",
            "<｜DSML｜parameter name=\"content\" string=\"true\"><![CDATA[fn main() { let s = \"</|DSML|tool_calls>\"; }]]></｜DSML｜parameter>\n",
            "<｜DSML｜parameter name=\"line\" string=\"false\">42</｜DSML｜parameter>\n",
            "</｜DSML｜invoke>\n",
            "</｜｜DSML｜｜tool_calls>\n",
            "Outro text"
        );
        let (cleaned, calls) = parse_tool_calls(text, &contract).unwrap();
        assert_eq!(cleaned, "Intro text\n\nOutro text");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].arguments["path"], "src/a.rs");
        assert_eq!(
            calls[0].arguments["content"],
            "fn main() { let s = \"</|DSML|tool_calls>\"; }"
        );
        assert_eq!(calls[0].arguments["line"], 42);
    }

    #[test]
    fn dsml_parser_rejects_wrong_nonce_and_unknown_tool() {
        let contract = DeepSeekToolContract {
            nonce: "good".to_string(),
            allowed_names: BTreeSet::from(["read_file".to_string()]),
            ..Default::default()
        };
        let bad_nonce = "<|DSML|tool_calls nonce=\"bad\"><|DSML|invoke name=\"read_file\"></|DSML|invoke></|DSML|tool_calls>";
        assert!(parse_tool_calls(bad_nonce, &contract).is_err());

        let bad_tool = "<|DSML|tool_calls nonce=\"good\"><|DSML|invoke name=\"exec_shell\"></|DSML|invoke></|DSML|tool_calls>";
        assert!(parse_tool_calls(bad_tool, &contract).is_err());
    }
}
