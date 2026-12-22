use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeModelCapability {
    pub id: &'static str,
    pub context_window: u64,
    pub max_output_tokens: u64,
    pub input_modalities: &'static [&'static str],
    pub effort_levels: &'static [&'static str],
    pub dynamic_thinking: bool,
    pub rejects_disabled_thinking: bool,
    pub mid_conversation_system: bool,
    pub mid_conversation_tool_changes: bool,
    pub per_turn_effort: bool,
    pub per_turn_timing: bool,
    pub web_search: bool,
    pub adaptive_only: bool,
    pub adaptive_only_binding: bool,
    pub preserved_thinking: bool,
    pub progress_display: bool,
    pub forced_tool_choice: bool,
    pub native_json_schema: bool,
    pub max_strict_tools: Option<usize>,
    pub between_tools: bool,
    pub allow_absent_tool_thinking: bool,
}

const TEXT_IMAGE: &[&str] = &["text", "image"];
const NO_EFFORT: &[&str] = &[];
const STANDARD_EFFORT: &[&str] = &["low", "medium", "high", "max"];
const FULL_EFFORT: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub(crate) fn canonical_effort_name(value: &str) -> Option<&'static str> {
    let value = value.trim();
    FULL_EFFORT
        .iter()
        .copied()
        .find(|level| level.eq_ignore_ascii_case(value))
}

const OPUS_55: ClaudeModelCapability = ClaudeModelCapability {
    id: "claude-opus-5-5",
    context_window: 1_000_000,
    max_output_tokens: 128_000,
    input_modalities: TEXT_IMAGE,
    effort_levels: FULL_EFFORT,
    dynamic_thinking: true,
    rejects_disabled_thinking: true,
    mid_conversation_system: true,
    mid_conversation_tool_changes: true,
    per_turn_effort: true,
    per_turn_timing: true,
    web_search: true,
    adaptive_only: false,
    adaptive_only_binding: false,
    preserved_thinking: true,
    progress_display: true,
    forced_tool_choice: false,
    native_json_schema: true,
    max_strict_tools: None,
    between_tools: false,
    allow_absent_tool_thinking: false,
};

const OPUS_56: ClaudeModelCapability = ClaudeModelCapability {
    id: "claude-opus-5-6",
    adaptive_only: true,
    adaptive_only_binding: true,
    max_strict_tools: Some(256),
    allow_absent_tool_thinking: true,
    ..OPUS_55
};

const OPUS_5: ClaudeModelCapability = ClaudeModelCapability {
    id: "claude-opus-5",
    rejects_disabled_thinking: false,
    per_turn_effort: false,
    per_turn_timing: false,
    preserved_thinking: false,
    progress_display: false,
    forced_tool_choice: true,
    native_json_schema: false,
    ..OPUS_55
};

const OPUS_46: ClaudeModelCapability = ClaudeModelCapability {
    id: "claude-opus-4-6",
    context_window: 200_000,
    effort_levels: STANDARD_EFFORT,
    mid_conversation_system: false,
    mid_conversation_tool_changes: false,
    native_json_schema: true,
    ..OPUS_5
};

/// Sanitized subset of the model catalog embedded in official Claude Code
/// 2.1.354 and the reviewed API model specifications. This is the
/// single runtime truth for model-gated OAuth behavior and static discovery;
/// unknown models deliberately receive no capability.
pub const CLAUDE_MODEL_CAPABILITIES: &[ClaudeModelCapability] = &[
    ClaudeModelCapability {
        id: "claude-fable-5-2",
        forced_tool_choice: true,
        allow_absent_tool_thinking: true,
        ..OPUS_55
    },
    OPUS_56,
    ClaudeModelCapability {
        id: "claude-sonnet-5-6",
        ..OPUS_56
    },
    OPUS_55,
    ClaudeModelCapability {
        id: "claude-sonnet-5-5",
        adaptive_only_binding: true,
        between_tools: true,
        ..OPUS_55
    },
    ClaudeModelCapability {
        id: "claude-haiku-5-5",
        rejects_disabled_thinking: false,
        per_turn_timing: false,
        adaptive_only_binding: true,
        forced_tool_choice: true,
        ..OPUS_55
    },
    ClaudeModelCapability {
        id: "claude-fable-5-1",
        forced_tool_choice: true,
        native_json_schema: false,
        ..OPUS_55
    },
    ClaudeModelCapability {
        id: "claude-fable-5",
        rejects_disabled_thinking: true,
        ..OPUS_5
    },
    OPUS_5,
    ClaudeModelCapability {
        id: "claude-opus-4-8",
        native_json_schema: true,
        ..OPUS_5
    },
    ClaudeModelCapability {
        id: "claude-sonnet-5",
        mid_conversation_tool_changes: false,
        progress_display: true,
        ..OPUS_5
    },
    OPUS_46,
    ClaudeModelCapability {
        id: "claude-sonnet-4-6",
        ..OPUS_46
    },
    ClaudeModelCapability {
        id: "claude-haiku-4-5-20251001",
        max_output_tokens: 64_000,
        effort_levels: NO_EFFORT,
        dynamic_thinking: false,
        ..OPUS_46
    },
];

pub static CLAUDE_MODEL_IDS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    CLAUDE_MODEL_CAPABILITIES
        .iter()
        .map(|capability| capability.id)
        .collect()
});

pub fn claude_model_capability(model: &str) -> Option<&'static ClaudeModelCapability> {
    let model = model.trim();
    let canonical = model
        .strip_suffix("[1m]")
        .or_else(|| model.strip_suffix("[1M]"))
        .unwrap_or(model);
    CLAUDE_MODEL_CAPABILITIES
        .iter()
        .find(|capability| capability.id == canonical)
}

/// Only apply these aliases to the official OAuth route, after checking the
/// requested name against the caller's model policy. Never strip arbitrary namespaces.
pub fn claude_oauth_model_alias(model: &str) -> Option<&'static str> {
    let name = model.trim();
    let base = name
        .strip_suffix("[1m]")
        .or_else(|| name.strip_suffix("[1M]"))
        .unwrap_or(name);
    let large = base != name;
    let id = base.strip_prefix("anthropic/").unwrap_or(base);
    match (id, large) {
        ("claude-opus-5.6" | "claude-opus-5-6", false) => Some("claude-opus-5-6"),
        ("claude-opus-5.6" | "claude-opus-5-6", true) => Some("claude-opus-5-6[1m]"),
        ("claude-sonnet-5.6" | "claude-sonnet-5-6", false) => Some("claude-sonnet-5-6"),
        ("claude-sonnet-5.6" | "claude-sonnet-5-6", true) => Some("claude-sonnet-5-6[1m]"),
        _ => None,
    }
}

pub fn supports_preserved_thinking(model: &str) -> bool {
    claude_model_capability(model).is_some_and(|capability| capability.preserved_thinking)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_56_aliases_are_exact_and_bounded() {
        for family in ["opus", "sonnet"] {
            let id = format!("claude-{family}-5-6");
            assert_eq!(
                claude_oauth_model_alias(&format!("anthropic/claude-{family}-5.6[1M]")).unwrap(),
                format!("{id}[1m]")
            );
            let cap = claude_model_capability(&format!("{id}[1M]")).unwrap();
            assert!(cap.adaptive_only && cap.native_json_schema && cap.preserved_thinking);
            assert!(!cap.forced_tool_choice && !cap.between_tools);
            assert_eq!(cap.max_strict_tools, Some(256));
        }
        for other in [
            "vendor/claude-opus-5-6",
            "claude-opus-5-60",
            "claude-opus-5.6[2m]",
            "anthropic/claude-opus-5-5",
        ] {
            assert_eq!(claude_oauth_model_alias(other), None);
        }
    }

    #[test]
    fn opus_5_5_capability_is_complete_and_suffix_aware() {
        let capability = claude_model_capability("claude-opus-5-5[1m]").unwrap();
        assert_eq!(capability.context_window, 1_000_000);
        assert_eq!(capability.max_output_tokens, 128_000);
        assert!(capability.dynamic_thinking);
        assert!(capability.rejects_disabled_thinking);
        assert!(capability.mid_conversation_system);
        assert!(capability.mid_conversation_tool_changes);
        assert!(capability.per_turn_effort);
        assert!(capability.per_turn_timing);
        assert_eq!(capability.effort_levels, FULL_EFFORT);
    }

    #[test]
    fn unknown_models_are_fail_closed() {
        assert!(claude_model_capability("claude-opus-next").is_none());
        assert!(claude_model_capability("vendor/claude-opus-5-5").is_none());
    }

    #[test]
    fn fable52_is_explicit_suffix_aware_and_preserves_all_effort_levels() {
        let capability = claude_model_capability("claude-fable-5-2[1m]").unwrap();
        assert_eq!(capability.max_output_tokens, 128_000);
        assert_eq!(capability.effort_levels, FULL_EFFORT);
        assert!(capability.per_turn_effort && capability.per_turn_timing);
        assert!(supports_preserved_thinking("claude-fable-5-2[1m]"));
        assert!(claude_model_capability("claude-fable-5-20").is_none());
    }
}
