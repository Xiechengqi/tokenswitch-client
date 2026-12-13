//! Validate the envelope before publishing a client-side patch. Filesystem
//! permissions and hunk application remain the responsibility of the client.
use serde_json::Value;

fn path(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

pub(super) fn structured(operation: &Value) -> bool {
    if !operation["path"].as_str().is_some_and(path) {
        return false;
    }
    match operation["type"].as_str() {
        Some("create_file" | "update_file") => operation["diff"]
            .as_str()
            .is_some_and(|diff| !diff.trim().is_empty() && !diff.contains('\0')),
        Some("delete_file") => operation.get("diff").is_none(),
        _ => false,
    }
}

/// Only accept the standalone multi-file Codex grammar. Never extract a patch
/// from Markdown, command lines, mixed JSON, or a truncated tool call.
pub(super) fn raw(input: &str) -> bool {
    if input.contains('\0') {
        return false;
    }
    let mut lines = input.lines().peekable();
    if lines.next() != Some("*** Begin Patch") {
        return false;
    }
    let mut files = 0;
    while let Some(line) = lines.next() {
        if line == "*** End Patch" {
            return files > 0 && lines.next().is_none();
        }
        files += 1;
        if let Some(name) = line.strip_prefix("*** Delete File: ") {
            if !path(name) {
                return false;
            }
            continue;
        }
        if let Some(name) = line.strip_prefix("*** Add File: ") {
            if !path(name) || lines.next_if(|line| line.starts_with('+')).is_none() {
                return false;
            }
            while lines.next_if(|line| line.starts_with('+')).is_some() {}
            continue;
        }
        if !line.strip_prefix("*** Update File: ").is_some_and(path) {
            return false;
        }
        let moved = lines.next_if(|line| line.starts_with("*** Move to: "));
        if moved.is_some_and(|line| !path(&line["*** Move to: ".len()..])) {
            return false;
        }
        let mut change = false;
        let mut hunk = false;
        while let Some(line) = lines.next_if(|line| !line.starts_with("*** ")) {
            if line == "@@" || line.starts_with("@@ ") {
                hunk = true;
            } else if line.starts_with(['+', '-']) {
                hunk = false;
                change = true;
            } else if !line.starts_with(' ') && !line.is_empty() {
                return false;
            }
        }
        if !change || hunk {
            return false;
        }
        lines.next_if_eq(&"*** End of File");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn devin_patch_requires_complete_files_and_unambiguous_operations() {
        let valid = "*** Begin Patch\n*** Update File: a\n@@\n-old\n+new\n*** Add File: b\n+b\n*** Delete File: c\n*** End Patch\n";
        assert!(raw(valid));
        assert!(raw(&valid.replace('\n', "\r\n")));
        for bad in [
            format!("echo {valid}"),
            format!("{valid}extra"),
            valid.replace("*** End Patch", ""),
            valid.replace("File: a", "File: "),
            valid.replace("-old\n+new", " context"),
            valid.replace("+b", "b"),
        ] {
            assert!(!raw(&bad));
        }
        assert!(structured(&json!({"type":"delete_file","path":"a"})));
        assert!(!structured(&json!({"type":"update_file","path":"a"})));
        assert!(!structured(&json!({"type":"delete_file","path":" "})));
        assert!(!structured(
            &json!({"type":"run","path":"a","diff":"command"})
        ));
    }
}
