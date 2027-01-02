//! Tools that the upstream service itself must run, such as Claude Code's
//! web search. An upstream without them is never sent an empty function that
//! nobody would execute.
use std::borrow::Cow;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::adapters::{self, UpstreamFormat};
use super::provider_ops::ProviderExecution;
use super::router::ProxyRoute;
use super::ProxyError;
use crate::domain::providers::share_operations::runs_own_search;
use crate::domain::providers::store::StoredProvider;
use crate::domain::usage::store::UsageLogContext;
use crate::domain::usage::traffic::SERVER_TOOL_UNSUPPORTED;
use crate::state::ServerState;

const PREFIX: &str = "[CC_SERVER_TOOL:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerTool {
    Search,
    Fetch,
    Code,
    Other,
}

impl ServerTool {
    fn code(self) -> &'static str {
        SERVER_TOOL_UNSUPPORTED[self as usize]
    }

    fn message(self) -> &'static str {
        match self {
            Self::Search => "This service can't search the web: its upstream has no search tool. No search was run. If you know a page address, fetch it directly, or answer without searching and say so. 这个服务不能搜索网页，这次没有搜。知道网址可以直接打开，否则请说明没有联网查证。",
            Self::Fetch => "This service can't open web pages: its upstream has no web fetch tool. No page was opened. Open the address with your own tools, or say that you could not read it. 这个服务不能在服务端读取网页，这次没有打开。请用自己的工具打开网址，否则请说明没有读到。",
            Self::Code => "This service can't run code: its upstream has no code execution tool. No code was run. Run it with your own tools, or say that it was not run. 这个服务不能在服务端运行代码，这次没有运行。请用自己的工具运行，否则请说明没有运行。",
            Self::Other => "This service can't run the requested server tool: its upstream does not have it. Nothing was run. Continue without it and say so. 这个服务的上游没有这个工具，这次没有运行。请不用它继续，并说明没有运行。",
        }
    }
}

impl ProxyError {
    fn server_tool(tool: ServerTool) -> Self {
        Self::bad_request(format!("{PREFIX}{}] {}", tool.code(), tool.message()))
    }

    pub(super) fn server_tool_rejection(&self) -> Option<(&'static str, &str)> {
        if self.status != axum::http::StatusCode::BAD_REQUEST {
            return None;
        }
        let (code, message) = self.message.strip_prefix(PREFIX)?.split_once("] ")?;
        let code = SERVER_TOOL_UNSUPPORTED.into_iter().find(|c| *c == code)?;
        Some((code, message))
    }
}

/// Anthropic tools run by the service have a versioned type and no schema.
/// A tool merely named `web_search` belongs to the client.
fn claude_server_tool(tool: &Value) -> Option<ServerTool> {
    if tool.get("input_schema").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let kind = tool.get("type")?.as_str()?;
    [
        ("web_search", ServerTool::Search),
        ("web_fetch", ServerTool::Fetch),
        ("code_execution", ServerTool::Code),
        ("tool_search_tool", ServerTool::Other),
        ("advisor", ServerTool::Other),
        ("mcp_toolset", ServerTool::Other),
    ]
    .into_iter()
    .find(|(family, _)| {
        kind.strip_prefix(family)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
    })
    .map(|(_, tool)| tool)
}

fn chosen_name(choice: Option<&Value>) -> Option<&str> {
    let choice = choice?;
    (choice.get("type")?.as_str()? == "tool")
        .then(|| choice.get("name")?.as_str().map(str::trim))
        .flatten()
}

/// The server tool a Claude request cannot do without, if any.
fn claude_requires(tools: Option<&Value>, choice: Option<&Value>) -> Option<ServerTool> {
    let tools = tools?.as_array()?;
    if let Some(name) = chosen_name(choice) {
        let mut named = tools.iter().filter(|tool| tool["name"] == name);
        if let Some(tool) = named.next().and_then(claude_server_tool) {
            return Some(tool);
        }
    }
    let choice = choice.and_then(|c| c.as_str().or_else(|| c.get("type")?.as_str()));
    if choice == Some("none") {
        return None;
    }
    let all = tools
        .iter()
        .map(claude_server_tool)
        .collect::<Option<Vec<_>>>()?;
    all.first().copied()
}

/// Gemini CLI sends its search and page reading as requests without functions.
fn gemini_requires(tools: Option<&Value>) -> Option<ServerTool> {
    let mut first = None;
    for (key, value) in tools?
        .as_array()?
        .iter()
        .map(Value::as_object)
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .flatten()
    {
        let tool = match key.as_str() {
            "googleSearch"
            | "google_search"
            | "googleSearchRetrieval"
            | "google_search_retrieval" => ServerTool::Search,
            "urlContext" | "url_context" => ServerTool::Fetch,
            "codeExecution" | "code_execution" => ServerTool::Code,
            "functionDeclarations" | "function_declarations"
                if value.as_array().is_some_and(Vec::is_empty) =>
            {
                continue
            }
            _ => return None,
        };
        first.get_or_insert(tool);
    }
    first
}

/// Whether this target loses server tools on the way upstream. The default is
/// yes for every converted request. Only drivers that search by themselves,
/// and OpenCode Zen with its own request rules, are left alone.
fn target_lacks_server_tools(
    execution: &ProviderExecution,
    stored: &StoredProvider,
    route: ProxyRoute,
    gemini_path: Option<&str>,
    body: &[u8],
) -> bool {
    if execution.driver_is("special.opencode_zen") || runs_own_search(&execution.plan) {
        return false;
    }
    let format = || adapters::upstream_format_for_route(stored, Some(route), body);
    match route {
        // Web sessions accept plain text only.
        ProxyRoute::ClaudeMessages => {
            super::web_session::is_web_session_driver(execution.plan.driver_id.as_str())
                || format() == Some(UpstreamFormat::OpenAiChat)
        }
        ProxyRoute::Gemini => {
            matches!(
                gemini_path.and_then(adapters::gemini_action),
                Some("generateContent" | "streamGenerateContent")
            ) && matches!(
                format(),
                Some(
                    UpstreamFormat::OpenAiChat
                        | UpstreamFormat::AnthropicMessages
                        | UpstreamFormat::OpenAiResponses
                )
            )
        }
        _ => false,
    }
}

// Messages may hold large files, so only the needed fields are kept.
#[derive(Deserialize)]
struct Declared {
    tools: Option<Value>,
    tool_choice: Option<Value>,
    stream: Option<Value>,
    model: Option<Value>,
}

/// Refuse, before anything is sent, a request that only asks the upstream to
/// run a tool it does not have. Malformed bodies keep their existing errors.
pub(super) async fn admit(
    state: &ServerState,
    execution: &ProviderExecution,
    stored: &StoredProvider,
    route: ProxyRoute,
    gemini_path: Option<&str>,
    body: &[u8],
    context: &mut UsageLogContext,
) -> Result<(), ProxyError> {
    if !target_lacks_server_tools(execution, stored, route, gemini_path, body) {
        return Ok(());
    }
    let Ok(declared) = serde_json::from_slice::<Declared>(body) else {
        return Ok(());
    };
    let gemini = route == ProxyRoute::Gemini;
    let required = if gemini {
        gemini_requires(declared.tools.as_ref())
    } else {
        claude_requires(declared.tools.as_ref(), declared.tool_choice.as_ref())
    };
    let Some(tool) = required else {
        return Ok(());
    };
    let model = if gemini {
        adapters::gemini_model_from_path(gemini_path)
    } else {
        declared
            .model
            .as_ref()
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    context.is_streaming = if gemini {
        gemini_path.and_then(adapters::gemini_action) == Some("streamGenerateContent")
    } else {
        declared.stream == Some(Value::Bool(true))
    };
    let error = ProxyError::server_tool(tool);
    super::usage::record_local_block(
        state,
        &execution.stored,
        context,
        &error,
        model.as_deref().unwrap_or_default(),
        false,
    )
    .await;
    Err(error)
}

/// Official parameters of tools that the client runs but declares without a
/// schema. Versions whose parameters were not confirmed stay as they are.
fn client_tool_schema(tool: &Value) -> Option<(&'static str, Value)> {
    if tool.get("input_schema").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let kind = tool.get("type")?.as_str()?;
    if kind.starts_with("bash_") {
        return Some((
            "Run a command in a persistent bash session. Set restart to true to reset the session.",
            json!({"type":"object","properties":{
                "command":{"type":"string","description":"The command to run. Required unless restart is true."},
                "restart":{"type":"boolean","description":"Set to true to restart the session."}
            }}),
        ));
    }
    (kind == "text_editor_20250728").then(|| (
        "View, create and edit text files. view shows a file or directory, create writes file_text, str_replace replaces one exact match of old_str with new_str, and insert adds insert_text after line insert_line.",
        json!({"type":"object","properties":{
            "command":{"type":"string","enum":["view","create","str_replace","insert"]},
            "path":{"type":"string","description":"Path to the file or directory."},
            "view_range":{"type":"array","items":{"type":"integer"},"description":"Optional first and last line for view."},
            "file_text":{"type":"string","description":"File content for create."},
            "old_str":{"type":"string","description":"Text to replace for str_replace. It must match exactly once."},
            "new_str":{"type":"string","description":"Replacement text for str_replace."},
            "insert_line":{"type":"integer","description":"Line to insert after. 0 is the beginning of the file."},
            "insert_text":{"type":"string","description":"Text to insert."}
        },"required":["command","path"]}),
    ))
}

fn needs_rewrite(input: &Value) -> bool {
    input
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|tool| claude_server_tool(tool).is_some() || client_tool_schema(tool).is_some())
}

fn rewrite_tools(request: &mut Map<String, Value>) {
    let Some(Value::Array(tools)) = request.remove("tools") else {
        return;
    };
    let (removed, mut kept): (Vec<_>, Vec<_>) = tools
        .into_iter()
        .partition(|tool| claude_server_tool(tool).is_some());
    for tool in &mut kept {
        if let Some((description, schema)) = client_tool_schema(tool) {
            tool["input_schema"] = schema;
            if tool.get("description").is_none_or(Value::is_null) {
                tool["description"] = json!(description);
            }
        }
    }
    let names_removed = chosen_name(request.get("tool_choice"))
        .is_some_and(|name| removed.iter().any(|tool| tool["name"] == name));
    if kept.is_empty() || names_removed {
        request.remove("tool_choice");
    }
    if !kept.is_empty() {
        request.insert("tools".into(), Value::Array(kept));
    }
}

/// The request without its conversation, as an upstream without server tools
/// should see it. Requests that need no change are borrowed unchanged.
pub(super) fn chat_controls(input: &Value) -> Cow<'_, Value> {
    let Some(fields) = input.as_object().filter(|_| needs_rewrite(input)) else {
        return Cow::Borrowed(input);
    };
    let mut controls = fields
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "messages" | "system"))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    rewrite_tools(&mut controls);
    Cow::Owned(Value::Object(controls))
}

/// The same rules for drivers that convert the whole Claude request in place.
pub(super) fn rewrite_request(request: &mut Value) {
    if needs_rewrite(request) {
        if let Some(request) = request.as_object_mut() {
            rewrite_tools(request);
        }
    }
    for block in request
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|message| message.get_mut("content")?.as_array_mut())
        .flatten()
    {
        if let Some(text) = history_text_block(block) {
            *block = text;
        }
    }
}

/// A server tool call or result from history as a plain text block.
pub(super) fn history_text_block(block: &Value) -> Option<Value> {
    let kind = block.get("type")?.as_str()?;
    let text = if matches!(kind, "server_tool_use" | "mcp_tool_use") {
        call_text(block)
    } else if kind.ends_with("_tool_result") {
        result_text(kind, block.get("content").unwrap_or(&Value::Null))
    } else {
        return None;
    };
    let mut output = json!({"type":"text","text":text});
    if let Some(cache) = block.get("cache_control") {
        output["cache_control"] = cache.clone();
    }
    Some(output)
}

fn call_text(block: &Value) -> String {
    let name = block["name"].as_str().unwrap_or("tool");
    let input = block.get("input").unwrap_or(&Value::Null);
    match (name, input["query"].as_str(), input["url"].as_str()) {
        ("web_search", Some(query), _) => format!("[Web search: {query}]"),
        ("web_fetch", _, Some(url)) => format!("[Web page opened: {url}]"),
        _ => format!("[Server tool {name}: {input}]"),
    }
}

fn result_text(kind: &str, content: &Value) -> String {
    let name = kind.trim_end_matches("_tool_result");
    if let Some(code) = content["error_code"].as_str() {
        return format!("[Server tool {name} failed: {code}]");
    }
    match name {
        "web_search" if content.is_array() => {
            let results = content
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|result| {
                    let url = result["url"].as_str()?;
                    let title = result["title"].as_str().unwrap_or(url);
                    Some(format!("- {title}\n  {url}"))
                })
                .collect::<Vec<_>>();
            if results.is_empty() {
                "[Web search returned no results]".into()
            } else {
                format!("[Web search results]\n{}", results.join("\n"))
            }
        }
        "web_fetch" if content["url"].is_string() => {
            let document = &content["content"];
            let mut lines = vec![format!(
                "[Web page content: {}]",
                content["url"].as_str().unwrap_or_default()
            )];
            lines.extend(document["title"].as_str().map(str::to_owned));
            // Binary pages stay out of the text.
            if document["source"]["type"] == "text" {
                lines.extend(document["source"]["data"].as_str().map(str::to_owned));
            }
            lines.join("\n")
        }
        _ => {
            let blocks = content.get("tool_references").unwrap_or(content);
            let text = if blocks.is_array() {
                super::anthropic_tool_wire::responses_tool_result_text(blocks)
            } else {
                content.to_string()
            };
            format!("[Server tool {name} result]\n{text}")
        }
    }
}

#[cfg(test)]
#[path = "server_tools/tests.rs"]
mod tests;
