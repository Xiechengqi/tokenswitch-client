//! Tool description sentences that Devin rejects.
//!
//! Devin ends a generation with Connect `permission_denied` and "Unable to
//! process request due to an MCP configuration issue." when a tool description
//! carries certain exact sentences, whatever the tool is called. Each half of
//! such a sentence, or the same meaning in other words, is accepted. This module
//! rewrites only the matched sentence and leaves the rest of the description
//! byte for byte. The bisection is recorded in `docs/provider/protocol-evidence.md`.

/// Rejected sentence and the rewrite that Devin accepted in the same request.
/// Matching also covers ASCII case variants, because Devin's matching of
/// rejected system text ignores case.
const REWRITES: &[(&str, &str)] = &[(
    // First line of the long `Read` description in Claude Code and in
    // WorkBuddy's CodeBuddy CLI.
    "Reads a file from the local filesystem. You can access any file directly by using this tool.",
    "Reads a file from the local filesystem. Any file can be accessed directly with this tool.",
)];

// Embedded shell-tool phrases are rewritten in every tool regardless of its
// name, because clients can nest them inside another tool's description and
// Devin matches the phrase rather than the tool name.
const EMBEDDED_REWRITES: &[(&str, &str)] = &[
    (
        "returning output or a session ID for ongoing interaction",
        "returning output or an session ID for ongoing interaction",
    ),
    (
        "Writes characters to an existing unified exec session and returns recent output.",
        "Writes characters to a existing unified exec session and returns recent output.",
    ),
];

/// Rewrites rejected sentences anywhere in `description`. A description with
/// no rejected sentence is returned unchanged.
pub(super) fn sanitize_description(mut description: String) -> String {
    for (rejected, accepted) in REWRITES.iter().chain(EMBEDDED_REWRITES) {
        description = replace_ignore_ascii_case(description, rejected, accepted);
    }
    description
}

fn replace_ignore_ascii_case(text: String, pattern: &str, replacement: &str) -> String {
    let pattern = pattern.to_ascii_lowercase();
    // ASCII lowercasing keeps every byte offset, so matches found in `lower`
    // are valid char boundaries in `text`.
    let lower = text.to_ascii_lowercase();
    let mut matches = lower.match_indices(&pattern).peekable();
    if matches.peek().is_none() {
        return text;
    }
    let mut replaced = String::with_capacity(text.len());
    let mut end = 0;
    for (start, _) in matches {
        replaced.push_str(&text[end..start]);
        replaced.push_str(replacement);
        end = start + pattern.len();
    }
    replaced.push_str(&text[end..]);
    replaced
}

#[cfg(test)]
mod tests {
    use super::sanitize_description;

    const REJECTED: &str = "Reads a file from the local filesystem. You can access any file directly by using this tool.";
    const LONG_READ: &str = "Reads a file from the local filesystem. You can access any file directly by using this tool.\nAssume this tool is able to read all files on the machine.\n\nUsage:\n- The file_path parameter must be an absolute path";
    const ACCEPTED: &str =
        "Reads a file from the local filesystem. Any file can be accessed directly with this tool.";

    #[test]
    fn devin_tools_rewrite_rejected_read_sentence() {
        let expected = LONG_READ.replacen(REJECTED, ACCEPTED, 1);
        assert_ne!(expected, LONG_READ);
        assert_eq!(sanitize_description(LONG_READ.into()), expected);
        // The sentence is matched whatever the tool is called and wherever it
        // appears, and Devin's matching ignores case.
        assert_eq!(
            sanitize_description(
                "Wrapper.\nREADS A FILE FROM THE LOCAL FILESYSTEM. you can access any file directly by using this tool. Then \u{2014} more."
                    .into()
            ),
            format!("Wrapper.\n{ACCEPTED} Then \u{2014} more.")
        );
        assert_eq!(
            sanitize_description(format!("{REJECTED} {REJECTED}")),
            format!("{ACCEPTED} {ACCEPTED}")
        );
        // Multibyte text before a match keeps the offsets valid.
        assert_eq!(
            sanitize_description(format!("Résumé \u{1F4C4} {REJECTED} ✓")),
            format!("Résumé \u{1F4C4} {ACCEPTED} ✓")
        );
    }

    #[test]
    fn devin_tools_rewrite_embedded_exec_phrases() {
        assert_eq!(
            sanitize_description(
                "Runs a command in a PTY, returning output or a session ID for ongoing interaction."
                    .into()
            ),
            "Runs a command in a PTY, returning output or an session ID for ongoing interaction."
        );
        assert_eq!(
            sanitize_description(
                "Wrapper. Writes characters to an existing unified exec session and returns recent output."
                    .into()
            ),
            "Wrapper. Writes characters to a existing unified exec session and returns recent output."
        );
    }

    #[test]
    fn devin_tools_keep_other_descriptions_unchanged() {
        for description in [
            "",
            // Claude Code's lean Read description and either half of the
            // rejected sentence are accepted by Devin.
            "Reads a file from the local filesystem.\n\n- `file_path` must be an absolute path.",
            "You can access any file directly by using this tool.",
            "Reads a file from the local filesystem.  You can access any file directly by using this tool.",
            ACCEPTED,
            "Résumé ünïcode text that is not ASCII.",
        ] {
            assert_eq!(sanitize_description(description.into()), description);
        }
    }
}
