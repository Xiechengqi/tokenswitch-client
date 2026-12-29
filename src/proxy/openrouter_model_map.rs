use super::copilot_model_map::{
    dashes_to_dot_in_last_version, ends_with_ascii_ci, strip_trailing_date,
};

pub(super) fn normalize(model: &str) -> String {
    let model = model.trim();
    if model.contains('/') {
        return model.into();
    }
    let (base, variant) = model.split_at(model.find(':').unwrap_or(model.len()));
    let prefixed = |prefix: &str| {
        base.len() > prefix.len()
            && base.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    };
    if prefixed("claude-") {
        let base = if ends_with_ascii_ci(base.as_bytes(), b"[1m]") {
            &base[..base.len() - 4]
        } else {
            base
        };
        let id = strip_trailing_date(base);
        let dotted = dashes_to_dot_in_last_version(id).or_else(|| {
            // Earlier IDs put the version before the family, e.g. claude-3-5-sonnet.
            let (version, family) = id.rsplit_once('-')?;
            dashes_to_dot_in_last_version(version).map(|v| format!("{v}-{family}"))
        });
        format!("anthropic/{}{variant}", dotted.as_deref().unwrap_or(id))
    } else if prefixed("gpt-") || (prefixed("o") && base.as_bytes()[1].is_ascii_digit()) {
        format!("openai/{model}")
    } else if prefixed("gemini-") {
        format!("google/{model}")
    } else {
        model.into()
    }
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn normalizes_only_recognized_bare_models() {
        for (input, expected) in [
            ("", ""),
            ("  ", ""),
            ("claude-", "claude-"),
            ("gpt-", "gpt-"),
            ("gemini-", "gemini-"),
            ("o", "o"),
            ("other", "other"),
            ("  custom:free  ", "custom:free"),
            ("gpt-:free", "gpt-:free"),
            ("@preset/chat", "@preset/chat"),
            ("~anthropic/claude-opus-5", "~anthropic/claude-opus-5"),
            (" gpt-a/b:free ", "gpt-a/b:free"),
            ("openai/gpt-5.4", "openai/gpt-5.4"),
            ("anthropic/claude-sonnet-5-5", "anthropic/claude-sonnet-5-5"),
            ("claude-sonnet-4-20250514", "anthropic/claude-sonnet-4"),
            ("claude-3-5-sonnet-20241022", "anthropic/claude-3.5-sonnet"),
            ("Claude-Opus-5[1M]", "anthropic/Claude-Opus-5"),
            ("claude-opus-5-1m", "anthropic/claude-opus-5-1m"),
            ("claude-opus-5-5[1m]:free", "anthropic/claude-opus-5.5:free"),
            ("claude-3-5-haiku:nitro", "anthropic/claude-3.5-haiku:nitro"),
            ("claude-x-1234567", "anthropic/claude-x-1234567"),
            ("claude-x-1234567a", "anthropic/claude-x-1234567a"),
            ("gpt-6.2", "openai/gpt-6.2"),
            (" GPT-X:nitro ", "openai/GPT-X:nitro"),
            ("gpt-5.4@low", "openai/gpt-5.4@low"),
            ("o3", "openai/o3"),
            ("o4-mini", "openai/o4-mini"),
            ("O12:free", "openai/O12:free"),
            ("Gemini-4", "google/Gemini-4"),
            ("gemini-x-2-5:free", "google/gemini-x-2-5:free"),
        ] {
            assert_eq!(normalize(input), expected, "{input}");
        }
    }

    #[test]
    fn matches_public_catalog_20261229() {
        for (input, expected) in [
            ("claude-haiku-4-5-20251001", "anthropic/claude-haiku-4.5"),
            ("claude-haiku-5-5", "anthropic/claude-haiku-5.5"),
            ("claude-opus-5", "anthropic/claude-opus-5"),
            ("claude-opus-4-8[1m]", "anthropic/claude-opus-4.8"),
            ("claude-opus-5-6", "anthropic/claude-opus-5.6"),
            ("claude-sonnet-4.6", "anthropic/claude-sonnet-4.6"),
            ("claude-sonnet-5-5", "anthropic/claude-sonnet-5.5"),
            (
                "claude-sonnet-5-6:batch",
                "anthropic/claude-sonnet-5.6:batch",
            ),
            ("claude-fable-5-2", "anthropic/claude-fable-5.2"),
            ("claude-mythos-5-1", "anthropic/claude-mythos-5.1"),
            ("gpt-5.4", "openai/gpt-5.4"),
            ("gpt-5.4-mini", "openai/gpt-5.4-mini"),
            ("gpt-5.4-nano:batch", "openai/gpt-5.4-nano:batch"),
            ("gpt-5.6-luna", "openai/gpt-5.6-luna"),
            ("gpt-5.6-terra-pro", "openai/gpt-5.6-terra-pro"),
            ("gpt-6.2-sol", "openai/gpt-6.2-sol"),
            ("gpt-6.2-astra", "openai/gpt-6.2-astra"),
            ("gemini-2.5-flash-lite", "google/gemini-2.5-flash-lite"),
            ("gemini-3-flash-preview", "google/gemini-3-flash-preview"),
            ("gemini-3.1-pro-preview", "google/gemini-3.1-pro-preview"),
            ("gemini-3.5-flash", "google/gemini-3.5-flash"),
            ("gemini-4-argon:batch", "google/gemini-4-argon:batch"),
        ] {
            assert_eq!(normalize(input), expected, "{input}");
            assert_eq!(normalize(expected), expected);
        }
    }
}
