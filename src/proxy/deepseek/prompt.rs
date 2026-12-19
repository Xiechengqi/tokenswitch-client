pub(crate) const DEFAULT_PROMPT_WEIGHT_LIMIT: usize = 88_000;
const MAX_TOOL_RESULT_WEIGHT: usize = 12_000;
const MAX_SUMMARY_LINES: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeltaPromptResult {
    ExactRetry,
    Delta(String),
    Diverged,
}

pub(crate) fn delta_prompt(prev: &str, cur: &str) -> DeltaPromptResult {
    if cur == prev {
        return DeltaPromptResult::ExactRetry;
    }
    if let Some(tail) = cur.strip_prefix(prev) {
        let trimmed = tail.trim_start_matches(['\n', ' ']);
        if trimmed.is_empty() {
            return DeltaPromptResult::ExactRetry;
        }
        return DeltaPromptResult::Delta(trimmed.to_string());
    }
    DeltaPromptResult::Diverged
}

/// Length and SHA-256 of the last prompt body sent on an upstream chat. It
/// answers the same prefix question as the text without retaining the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptFingerprint {
    len: usize,
    digest: [u8; 32],
}

impl PromptFingerprint {
    pub fn of(text: &str) -> Self {
        Self {
            len: text.len(),
            digest: sha256(text.as_bytes()),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn is_prefix_of(&self, text: &str) -> bool {
        text.len() >= self.len
            && text.is_char_boundary(self.len)
            && sha256(&text.as_bytes()[..self.len]) == self.digest
    }
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

/// `delta_prompt` against a fingerprint of the previous body.
pub(crate) fn delta_prompt_from(prev: &PromptFingerprint, cur: &str) -> DeltaPromptResult {
    if !prev.is_prefix_of(cur) {
        return DeltaPromptResult::Diverged;
    }
    let trimmed = cur[prev.len..].trim_start_matches(['\n', ' ']);
    if trimmed.is_empty() {
        DeltaPromptResult::ExactRetry
    } else {
        DeltaPromptResult::Delta(trimmed.to_string())
    }
}

pub(crate) fn weighted_len(text: &str) -> usize {
    text.chars().map(char_weight).sum()
}

fn char_weight(ch: char) -> usize {
    let code = ch as u32;
    if code >= 0x10000 || code >= 0x1100 {
        2
    } else {
        1
    }
}

pub(crate) fn compress_prompt(prompt: &str, limit: usize) -> String {
    if limit == 0 || weighted_len(prompt) <= limit {
        return prompt.to_string();
    }

    // Stage 1: lossless whitespace normalization outside triple-backtick fences.
    let stage1 = normalize_outside_fences(prompt);
    if weighted_len(&stage1) <= limit {
        return stage1;
    }

    // Stage 2: cap oversized Tool result blocks keeping head + tail.
    let stage2 = truncate_large_tool_results(&stage1, MAX_TOOL_RESULT_WEIGHT);
    if weighted_len(&stage2) <= limit {
        return stage2;
    }

    // Stage 3: drop oldest turns into brief summaries while preserving <system> and latest turn.
    let stage3 = summarize_oldest_turns(&stage2, limit);
    if weighted_len(&stage3) <= limit {
        return stage3;
    }

    // Stage 4: final safety truncation if a single turn still exceeds the limit.
    truncate_to_weight(&stage3, limit)
}

fn normalize_outside_fences(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    let mut consecutive_blank = 0usize;
    for (index, line) in text.split('\n').enumerate() {
        let toggles = line.matches("```").count() % 2 == 1;
        if in_fence || toggles {
            if toggles {
                in_fence = !in_fence;
            }
            consecutive_blank = 0;
            if index > 0 {
                out.push('\n');
            }
            out.push_str(line);
            continue;
        }
        let cleaned = line.trim_end();
        if cleaned.is_empty() {
            consecutive_blank += 1;
            if consecutive_blank > 1 {
                continue;
            }
        } else {
            consecutive_blank = 0;
        }
        if index > 0 {
            out.push('\n');
        }
        out.push_str(cleaned);
    }
    out
}

fn truncate_large_tool_results(text: &str, max_weight: usize) -> String {
    let segments = split_blocks(text);
    let mut out = Vec::with_capacity(segments.len());
    for seg in segments {
        if seg.starts_with("Tool result") && weighted_len(seg) > max_weight {
            let head_budget = (max_weight * 6) / 10;
            let tail_budget = (max_weight * 3) / 10;
            let head = take_prefix_weight(seg, head_budget);
            let tail = take_suffix_weight(seg, tail_budget);
            out.push(format!("{head}\n...[tool output truncated]...\n{tail}"));
        } else {
            out.push(seg.to_string());
        }
    }
    out.join("\n\n")
}

fn summarize_oldest_turns(text: &str, limit: usize) -> String {
    let (system_block, body) = split_system_prefix(text);
    let turns = split_blocks(body);
    if turns.len() <= 1 {
        return text.to_string();
    }
    let system_weight = system_block.map_or(0, weighted_len);
    let latest = *turns.last().unwrap_or(&"");
    let mut kept_tail: Vec<&str> = vec![latest];
    let mut used = system_weight
        .saturating_add(weighted_len(latest))
        .saturating_add(256);

    let mut dropped: Vec<&str> = Vec::new();
    for turn in turns[..turns.len() - 1].iter().rev() {
        let w = weighted_len(turn).saturating_add(2);
        if used.saturating_add(w) <= limit {
            kept_tail.push(turn);
            used = used.saturating_add(w);
        } else {
            dropped.push(turn);
        }
    }
    kept_tail.reverse();
    dropped.reverse();

    let mut parts = Vec::new();
    if let Some(sys) = system_block {
        parts.push(sys.to_string());
    }
    if !dropped.is_empty() {
        let summary_lines: Vec<String> = dropped
            .iter()
            .rev()
            .take(MAX_SUMMARY_LINES)
            .rev()
            .map(|turn| {
                let first_line = turn.lines().next().unwrap_or("").trim();
                format!("- {}", take_prefix_weight(first_line, 120))
            })
            .collect();
        parts.push(format!(
            "[Earlier conversation summary ({} turns omitted):\n{}]",
            dropped.len(),
            summary_lines.join("\n")
        ));
    }
    for turn in kept_tail {
        parts.push(turn.to_string());
    }
    parts.join("\n\n")
}

fn split_system_prefix(text: &str) -> (Option<&str>, &str) {
    if text.starts_with("<system>") {
        if let Some(end) = text.find("</system>") {
            let after = end + "</system>".len();
            let rest = text[after..].trim_start_matches(['\n', '\r']);
            return (Some(&text[..after]), rest);
        }
    }
    (None, text)
}

fn split_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut start = 0usize;
    let mut in_fence = false;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"```") {
            in_fence = !in_fence;
            i += 3;
            continue;
        }
        if !in_fence && bytes[i..].starts_with(b"\n\n") {
            let chunk = &text[start..i];
            if !chunk.trim().is_empty() {
                blocks.push(chunk);
            }
            i += 2;
            while i < bytes.len() && bytes[i] == b'\n' {
                i += 1;
            }
            start = i;
            continue;
        }
        i += 1;
    }
    if start < text.len() {
        let chunk = &text[start..];
        if !chunk.trim().is_empty() {
            blocks.push(chunk);
        }
    }
    blocks
}

fn take_prefix_weight(text: &str, max_weight: usize) -> &str {
    let mut weight = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let w = char_weight(ch);
        if weight.saturating_add(w) > max_weight {
            break;
        }
        weight += w;
        end = idx + ch.len_utf8();
    }
    &text[..end]
}

fn take_suffix_weight(text: &str, max_weight: usize) -> &str {
    let mut weight = 0usize;
    let mut start = text.len();
    for (idx, ch) in text.char_indices().rev() {
        let w = char_weight(ch);
        if weight.saturating_add(w) > max_weight {
            break;
        }
        weight += w;
        start = idx;
    }
    &text[start..]
}

fn truncate_to_weight(text: &str, limit: usize) -> String {
    let marker = "\n...[prompt truncated to fit limit]";
    let budget = limit.saturating_sub(weighted_len(marker));
    format!("{}{marker}", take_prefix_weight(text, budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_delta_matches_text_delta_without_retaining_text() {
        let prev = "User: 你好\n\nAssistant: ok";
        let fp = PromptFingerprint::of(prev);
        for cur in [
            prev,
            "User: 你好\n\nAssistant: ok\n\nUser: next",
            "User: 你好\n\nAssistant: changed",
            "User: 你",
            "",
        ] {
            assert_eq!(
                delta_prompt_from(&fp, cur),
                delta_prompt(prev, cur),
                "{cur:?}"
            );
        }
        // A byte offset inside a multi-byte character is never a prefix match.
        let fp = PromptFingerprint {
            len: 7,
            ..PromptFingerprint::of("User: 你好")
        };
        assert_eq!(
            delta_prompt_from(&fp, "User: 你好"),
            DeltaPromptResult::Diverged
        );
    }

    #[test]
    fn delta_prompt_handles_exact_retry_extension_and_divergence() {
        assert_eq!(
            delta_prompt("User: hi", "User: hi"),
            DeltaPromptResult::ExactRetry
        );
        assert_eq!(
            delta_prompt("User: hi", "User: hi\n\nAssistant: ok\n\nUser: next"),
            DeltaPromptResult::Delta("Assistant: ok\n\nUser: next".to_string())
        );
        assert_eq!(
            delta_prompt("User: hi", "User: different"),
            DeltaPromptResult::Diverged
        );
    }

    #[test]
    fn compress_prompt_preserves_system_latest_turn_and_code_fences() {
        let prompt = format!(
            "<system>\nRules\n</system>\n\nUser: old1 {}\n\nAssistant: old2 {}\n\nTool result (read): {}\n\nUser: latest ```\nline1\n\n\nline2\n```",
            "a".repeat(500),
            "b".repeat(500),
            "c".repeat(2000),
        );
        let compressed = compress_prompt(&prompt, 600);
        assert!(weighted_len(&compressed) <= 600);
        assert!(compressed.contains("<system>\nRules\n</system>"));
        assert!(compressed.contains("User: latest ```\nline1\n\n\nline2\n```"));
    }
}
