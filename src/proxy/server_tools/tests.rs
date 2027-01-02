use super::*;
use crate::proxy::transforms;

fn hosted(kind: &str, name: &str) -> Value {
    json!({"type":kind,"name":name,"max_uses":8})
}

fn read_file() -> Value {
    json!({"name":"read_file","description":"Read a file","input_schema":{
        "type":"object","properties":{"path":{"type":"string"}},"required":["path"]}})
}

fn claude(tools: Value, choice: Value) -> Option<ServerTool> {
    claude_requires(Some(&tools), Some(&choice))
}

#[test]
fn only_versioned_tools_without_a_schema_run_on_the_service() {
    for (kind, expected) in [
        ("web_search_20250305", Some(ServerTool::Search)),
        ("web_search_20260209", Some(ServerTool::Search)),
        ("web_fetch_20250910", Some(ServerTool::Fetch)),
        ("code_execution_20250825", Some(ServerTool::Code)),
        ("tool_search_tool_regex_20251119", Some(ServerTool::Other)),
        ("advisor_20260301", Some(ServerTool::Other)),
        ("custom", None),
        ("bash_20250124", None),
        ("text_editor_20250728", None),
        ("computer_20250124", None),
        ("memory_20250818", None),
        ("web_searcher", None),
    ] {
        assert_eq!(claude_server_tool(&hosted(kind, "x")), expected, "{kind}");
    }
    // The name decides nothing.
    for tool in [
        json!({"name":"web_search"}),
        json!({"name":"web_search","input_schema":{"type":"object"}}),
        json!({"type":"custom","name":"web_search","input_schema":{"type":"object"}}),
        json!({"type":"web_search_20250305","name":"web_search","input_schema":{"type":"object"}}),
    ] {
        assert_eq!(claude_server_tool(&tool), None, "{tool}");
    }
}

#[test]
fn claude_requests_are_refused_only_when_a_server_tool_is_indispensable() {
    let search = || hosted("web_search_20250305", "web_search");
    let fetch = || hosted("web_fetch_20250910", "web_fetch");
    let named = |name: &str| json!({"type":"tool","name":name});
    let auto = json!({"type":"auto"});
    for (tools, choice, expected) in [
        (json!([search()]), Value::Null, Some(ServerTool::Search)),
        (json!([search()]), auto.clone(), Some(ServerTool::Search)),
        (
            json!([search()]),
            named("web_search"),
            Some(ServerTool::Search),
        ),
        (
            json!([fetch(), search()]),
            auto.clone(),
            Some(ServerTool::Fetch),
        ),
        (
            json!([read_file(), search()]),
            named("web_search"),
            Some(ServerTool::Search),
        ),
        (json!([read_file(), search()]), auto.clone(), None),
        (json!([read_file(), search()]), json!({"type":"any"}), None),
        (json!([read_file(), search()]), named("read_file"), None),
        // The caller asked for an answer without tools.
        (json!([search()]), json!({"type":"none"}), None),
        (json!([]), Value::Null, None),
        (json!([read_file()]), Value::Null, None),
        (
            json!([{"name":"web_search","input_schema":{"type":"object"}}]),
            named("web_search"),
            None,
        ),
    ] {
        assert_eq!(
            claude(tools.clone(), choice.clone()),
            expected,
            "{tools} {choice}"
        );
    }
    assert_eq!(claude_requires(None, None), None);
}

#[test]
fn gemini_requests_are_refused_only_without_functions() {
    for (tools, expected) in [
        (json!([{"googleSearch":{}}]), Some(ServerTool::Search)),
        (json!([{"google_search":{}}]), Some(ServerTool::Search)),
        (json!([{"urlContext":{}}]), Some(ServerTool::Fetch)),
        (json!([{"codeExecution":{}}]), Some(ServerTool::Code)),
        (
            json!([{"functionDeclarations":[]},{"googleSearch":{}}]),
            Some(ServerTool::Search),
        ),
        (
            json!([{"functionDeclarations":[{"name":"read"}]},{"googleSearch":{}}]),
            None,
        ),
        (
            json!([{"functionDeclarations":[{"name":"read"}],"googleSearch":{}}]),
            None,
        ),
        (json!([{"functionDeclarations":[]}]), None),
        (json!([]), None),
    ] {
        assert_eq!(gemini_requires(Some(&tools)), expected, "{tools}");
    }
}

#[test]
fn rejection_keeps_a_clean_bilingual_message_and_its_own_code() {
    for (tool, code, english, chinese) in [
        (
            ServerTool::Search,
            "web_search_unsupported",
            "can't search the web",
            "不能搜索网页",
        ),
        (
            ServerTool::Fetch,
            "web_fetch_unsupported",
            "can't open web pages",
            "不能在服务端读取网页",
        ),
        (
            ServerTool::Code,
            "code_execution_unsupported",
            "can't run code",
            "不能在服务端运行代码",
        ),
        (
            ServerTool::Other,
            "server_tool_unsupported",
            "can't run the requested server tool",
            "上游没有这个工具",
        ),
    ] {
        let error = ProxyError::server_tool(tool);
        assert_eq!(error.status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(error.error_code(), code);
        let message = error.client_message();
        assert!(message.starts_with("This service"), "{message}");
        assert!(message.find(english).unwrap() < message.find(chinese).unwrap());
    }
    let other = ProxyError::bad_request("[CC_SERVER_TOOL:made_up] text");
    assert_eq!(other.server_tool_rejection(), None);
}

#[test]
fn requests_without_server_tools_are_borrowed_unchanged() {
    for request in [
        json!({"messages":[]}),
        json!({"tools":[],"tool_choice":{"type":"auto"},"messages":[]}),
        json!({"tools":[read_file()],"tool_choice":{"type":"any"},"messages":[]}),
        json!({"tools":[{"name":"web_search","description":"Mine","input_schema":{"type":"object"}}],"messages":[]}),
        // Parameters not confirmed, so these stay as they were.
        json!({"tools":[hosted("memory_20250818", "memory"), hosted("text_editor_20250124", "str_replace_editor")],"messages":[]}),
    ] {
        assert!(
            matches!(chat_controls(&request), Cow::Borrowed(_)),
            "{request}"
        );
        let mut rewritten = request.clone();
        rewrite_request(&mut rewritten);
        assert_eq!(rewritten.to_string(), request.to_string());
    }
}

#[test]
fn chat_requests_keep_client_tools_and_drop_server_tools() {
    let request = |tools: Value, choice: Value| {
        json!({"model":"m","max_tokens":9,"tools":tools,"tool_choice":choice,
            "messages":[{"role":"user","content":"hi"}]})
    };
    let search = || hosted("web_search_20250305", "web_search");
    for (choice, expected) in [("auto", "auto"), ("any", "required")] {
        let choice = json!({"type":choice});
        let mixed = transforms::anthropic_to_openai_chat(&request(
            json!([search(), read_file()]),
            choice.clone(),
        ))
        .unwrap();
        let plain =
            transforms::anthropic_to_openai_chat(&request(json!([read_file()]), choice)).unwrap();
        assert_eq!(mixed.to_string(), plain.to_string());
        assert_eq!(mixed["tools"].as_array().unwrap().len(), 1);
        assert_eq!(mixed["tools"][0]["function"]["name"], "read_file");
        assert_eq!(mixed["tool_choice"], expected);
    }
    // Nothing is left to choose from.
    for chat in [
        transforms::anthropic_to_openai_chat(&request(json!([search()]), json!({"type":"none"}))),
        transforms::anthropic_to_product_chat(
            &request(json!([search()]), json!({"type":"none"})),
            false,
        ),
        crate::proxy::codebuddy_runtime::transform_buddy_claude_request(&request(
            json!([search()]),
            json!({"type":"none"}),
        )),
    ] {
        let chat = chat.unwrap();
        assert!(chat.get("tools").is_none(), "{chat}");
        assert!(chat.get("tool_choice").is_none(), "{chat}");
    }
    // OpenCode Zen keeps its own request shape.
    let zen = transforms::anthropic_to_openai_chat_preserving_history(
        &request(json!([search()]), json!({"type":"auto"})),
        false,
    )
    .unwrap();
    assert_eq!(zen["tools"][0]["function"]["name"], "web_search");
    assert_eq!(zen["tool_choice"], "auto");
}

#[test]
fn client_tools_without_a_schema_get_their_official_parameters() {
    let chat = transforms::anthropic_to_openai_chat(&json!({"model":"m","messages":[],"tools":[
        {"type":"bash_20250124","name":"bash"},
        {"type":"text_editor_20250728","name":"str_replace_based_edit_tool"}
    ]}))
    .unwrap();
    let bash = &chat["tools"][0]["function"];
    assert_eq!(bash["name"], "bash");
    assert!(!bash["description"].as_str().unwrap().is_empty());
    assert_eq!(
        bash["parameters"]["properties"]["command"]["type"],
        "string"
    );
    assert_eq!(
        bash["parameters"]["properties"]["restart"]["type"],
        "boolean"
    );
    let editor = &chat["tools"][1]["function"];
    assert_eq!(editor["name"], "str_replace_based_edit_tool");
    assert_eq!(editor["parameters"]["required"], json!(["command", "path"]));
    assert_eq!(
        editor["parameters"]["properties"]["insert_text"]["type"],
        "string"
    );
}

#[test]
fn searches_in_the_history_become_readable_text() {
    let cases = [
        (
            json!({"type":"server_tool_use","id":"s","name":"web_search","input":{"query":"rust 2027"}}),
            "[Web search: rust 2027]",
        ),
        (
            json!({"type":"web_search_tool_result","tool_use_id":"s","content":[
                {"type":"web_search_result","title":"Rust blog","url":"https://blog.example/","encrypted_content":"SECRET","page_age":"1 day"},
                {"type":"web_search_result","url":"https://plain.example/"}]}),
            "[Web search results]\n- Rust blog\n  https://blog.example/\n- https://plain.example/\n  https://plain.example/",
        ),
        (
            json!({"type":"web_search_tool_result","tool_use_id":"s","content":[]}),
            "[Web search returned no results]",
        ),
        (
            json!({"type":"web_search_tool_result","tool_use_id":"s","content":{"type":"web_search_tool_result_error","error_code":"max_uses_exceeded"}}),
            "[Server tool web_search failed: max_uses_exceeded]",
        ),
        (
            json!({"type":"server_tool_use","id":"f","name":"web_fetch","input":{"url":"https://a.example/"}}),
            "[Web page opened: https://a.example/]",
        ),
        (
            json!({"type":"web_fetch_tool_result","tool_use_id":"f","content":{"type":"web_fetch_result","url":"https://a.example/",
                "content":{"type":"document","title":"A","source":{"type":"text","media_type":"text/plain","data":"Body"}}}}),
            "[Web page content: https://a.example/]\nA\nBody",
        ),
        (
            json!({"type":"server_tool_use","id":"c","name":"bash_code_execution","input":{"command":"ls"}}),
            "[Server tool bash_code_execution: {\"command\":\"ls\"}]",
        ),
        (
            json!({"type":"bash_code_execution_tool_result","tool_use_id":"c","content":{"stdout":"a.txt"}}),
            "[Server tool bash_code_execution result]\n{\"stdout\":\"a.txt\"}",
        ),
        (
            json!({"type":"tool_search_tool_result","tool_use_id":"t","content":{"type":"tool_search_tool_search_result",
                "tool_references":[{"type":"tool_reference","tool_name":"read_file"}]}}),
            "[Server tool tool_search result]\nTool loaded: read_file",
        ),
        (
            json!({"type":"mcp_tool_result","tool_use_id":"m","content":[{"type":"text","text":"ok"}]}),
            "[Server tool mcp result]\nok",
        ),
    ];
    for (block, expected) in cases {
        assert_eq!(history_text_block(&block).unwrap()["text"], expected);
    }
    for kind in ["text", "tool_use", "tool_result", "image", "thinking"] {
        assert_eq!(history_text_block(&json!({"type":kind})), None, "{kind}");
    }
    let cached = json!({"type":"server_tool_use","name":"web_search","input":{"query":"q"},
        "cache_control":{"type":"ephemeral"}});
    assert_eq!(
        history_text_block(&cached).unwrap()["cache_control"],
        json!({"type":"ephemeral"})
    );
}

#[test]
fn whole_requests_are_rewritten_in_place_by_the_same_rules() {
    let mut request = json!({"model":"m",
        "tools":[hosted("web_search_20250305", "web_search"), read_file()],
        "tool_choice":{"type":"auto"},
        "messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[
            {"type":"server_tool_use","id":"s","name":"web_search","input":{"query":"q"}},
            {"type":"text","text":"done"}]}]});
    rewrite_request(&mut request);
    assert_eq!(request["tools"], json!([read_file()]));
    assert_eq!(request["tool_choice"], json!({"type":"auto"}));
    assert_eq!(request["messages"][0]["content"], "hi");
    assert_eq!(
        request["messages"][1]["content"],
        json!([{"type":"text","text":"[Web search: q]"},{"type":"text","text":"done"}])
    );
}
