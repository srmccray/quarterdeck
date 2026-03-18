use anyhow::Result;
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{
    CoreEvent, CoreEventPayload, CoreEventType, FileAction, FileReference,
    PostToolUsePayload,
};

use crate::normalizer::build_idempotency_key;

/// Normalize a PostToolUse hook payload into a CoreEvent.
///
/// Claude Code stdin shape:
/// ```json
/// {
///   "session_id": "abc123",
///   "tool_name": "Write",
///   "tool_use_id": "toolu_01XYZ",
///   "tool_input": { ... },
///   "tool_response": { ... }
/// }
/// ```
pub fn normalize(
    session_id: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let tool_name = input
        .get("tool_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();

    let tool_use_id = input
        .get("tool_use_id")
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    let is_error = input
        .get("is_error")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let succeeded = !is_error;

    let tool_input = input.get("tool_input").unwrap_or(&serde_json::Value::Null);
    let tool_response = input
        .get("tool_response")
        .unwrap_or(&serde_json::Value::Null);

    let (file_references, lines_added, lines_removed) =
        extract_file_references(&tool_name, tool_input, tool_response);

    let bash_command = if tool_name == "Bash" {
        tool_input
            .get("command")
            .and_then(|v| v.as_str())
            .map(|s| s.chars().take(512).collect::<String>())
    } else {
        None
    };

    let result_summary = summarize_tool_response(tool_response);

    let idempotency_key = build_idempotency_key(
        "claude-code",
        session_id,
        &CoreEventType::PostToolUse,
        occurred_at,
    );

    Ok(CoreEvent {
        idempotency_key,
        source: "claude-code".to_owned(),
        session_key: session_id.to_owned(),
        event_type: CoreEventType::PostToolUse,
        occurred_at,
        payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
            tool_name,
            tool_use_id,
            file_references,
            lines_added,
            lines_removed,
            bash_command,
            succeeded,
            has_errors: !succeeded,
            result_summary,
        }),
        branch,
        cwd,
    })
}

/// Extract file references from a PostToolUse event, returning:
/// - the list of `FileReference` values
/// - optional `lines_added`
/// - optional `lines_removed`
///
/// Mapping follows the spec table in Section 5 of the phase-1 spec.
fn extract_file_references(
    tool_name: &str,
    tool_input: &serde_json::Value,
    tool_response: &serde_json::Value,
) -> (Vec<FileReference>, Option<i32>, Option<i32>) {
    match tool_name {
        "Read" => {
            let refs = single_file_ref(tool_input, "file_path", FileAction::Read, None);
            (refs, None, None)
        }
        "Write" => {
            let (lines_added, lines_removed) = lines_for_write(tool_input);
            let refs = single_file_ref(
                tool_input,
                "file_path",
                FileAction::Create,
                lines_added,
            );
            (refs, lines_added, lines_removed)
        }
        "Edit" => {
            let (lines_added, lines_removed) = lines_for_edit(tool_response);
            let refs = single_file_ref(
                tool_input,
                "file_path",
                FileAction::Write,
                lines_added,
            );
            (refs, lines_added, lines_removed)
        }
        "MultiEdit" => {
            let refs = multi_edit_refs(tool_input);
            let total_lines: i32 = refs.iter().filter_map(|r| r.lines_changed).sum();
            let lines_added = if total_lines > 0 {
                Some(total_lines)
            } else {
                None
            };
            (refs, lines_added, None)
        }
        "Bash" => {
            let refs = bash_refs(tool_input);
            (refs, None, None)
        }
        "Glob" => {
            let refs = glob_refs(tool_response);
            (refs, None, None)
        }
        "Grep" => {
            let refs = grep_refs(tool_input, tool_response);
            (refs, None, None)
        }
        "LS" => {
            let refs = single_file_ref(tool_input, "path", FileAction::Read, None);
            (refs, None, None)
        }
        "NotebookRead" => {
            let refs =
                single_file_ref(tool_input, "notebook_path", FileAction::Read, None);
            (refs, None, None)
        }
        "NotebookEdit" => {
            let refs =
                single_file_ref(tool_input, "notebook_path", FileAction::Write, None);
            (refs, None, None)
        }
        _ => (vec![], None, None),
    }
}

/// Build a single-element vec from a named string field in tool_input.
fn single_file_ref(
    tool_input: &serde_json::Value,
    field: &str,
    action: FileAction,
    lines_changed: Option<i32>,
) -> Vec<FileReference> {
    tool_input
        .get(field)
        .and_then(|v| v.as_str())
        .filter(|p| !p.is_empty())
        .map(|path| {
            vec![FileReference {
                path: path.to_owned(),
                action,
                lines_changed,
            }]
        })
        .unwrap_or_default()
}

/// For Write tool: lines_added = number of lines in tool_input.content; lines_removed = 0.
fn lines_for_write(tool_input: &serde_json::Value) -> (Option<i32>, Option<i32>) {
    tool_input
        .get("content")
        .and_then(|v| v.as_str())
        .map(|content| {
            let added = content.lines().count() as i32;
            (Some(added), Some(0))
        })
        .unwrap_or((None, None))
}

/// For Edit tool: count `+` / `-` prefix lines from diff in tool_response if available.
fn lines_for_edit(
    tool_response: &serde_json::Value,
) -> (Option<i32>, Option<i32>) {
    // tool_response may be a string diff or a JSON object with a "output" / "content" field
    let diff_text = extract_text_from_response(tool_response);
    if let Some(diff) = diff_text {
        let mut added = 0i32;
        let mut removed = 0i32;
        for line in diff.lines() {
            if line.starts_with('+') && !line.starts_with("+++") {
                added += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                removed += 1;
            }
        }
        if added > 0 || removed > 0 {
            return (Some(added), Some(removed));
        }
    }
    (None, None)
}

/// Extract a plain text string from a tool_response value, regardless of shape.
fn extract_text_from_response(response: &serde_json::Value) -> Option<String> {
    match response {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(_) => response
            .get("output")
            .or_else(|| response.get("content"))
            .and_then(|v| v.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

/// Build file references for MultiEdit: each edit has a `file_path`.
fn multi_edit_refs(tool_input: &serde_json::Value) -> Vec<FileReference> {
    tool_input
        .get("edits")
        .and_then(|v| v.as_array())
        .map(|edits| {
            edits
                .iter()
                .filter_map(|edit| {
                    edit.get("file_path")
                        .and_then(|v| v.as_str())
                        .filter(|p| !p.is_empty())
                        .map(|path| FileReference {
                            path: path.to_owned(),
                            action: FileAction::Write,
                            lines_changed: None,
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Extract path-like tokens from a Bash command.
///
/// Matches tokens that start with `/`, `./`, or `~/` up to the first
/// whitespace or shell metacharacter. Limited to 20 paths to avoid bloat
/// from commands like `find /`.
fn bash_refs(tool_input: &serde_json::Value) -> Vec<FileReference> {
    let command = match tool_input.get("command").and_then(|v| v.as_str()) {
        Some(c) => c,
        None => return vec![],
    };

    extract_paths_from_bash(command)
        .into_iter()
        .map(|path| FileReference {
            path,
            action: FileAction::Execute,
            lines_changed: None,
        })
        .collect()
}

/// Extract up to 20 path-like tokens from a bash command string.
pub(crate) fn extract_paths_from_bash(command: &str) -> Vec<String> {
    let shell_metas = ['|', '&', ';', '(', ')', '<', '>', '`', '$', '\'', '"'];
    let mut paths = Vec::new();

    for token in command.split_whitespace() {
        if paths.len() >= 20 {
            break;
        }
        // Strip leading shell metacharacters
        let token = token.trim_start_matches(|c: char| shell_metas.contains(&c));
        if token.starts_with('/') || token.starts_with("./") || token.starts_with("~/")
        {
            // Trim trailing shell metacharacters
            let clean = token
                .trim_end_matches(|c: char| shell_metas.contains(&c) || c == ',');
            if !clean.is_empty() {
                paths.push(clean.to_owned());
            }
        }
    }

    paths
}

/// Extract file references from a Glob tool response.
///
/// The response is typically a JSON array of matched paths, or a newline-separated
/// string. Each matched path becomes a Read reference.
fn glob_refs(tool_response: &serde_json::Value) -> Vec<FileReference> {
    let paths = match tool_response {
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        serde_json::Value::Object(_) => tool_response
            .get("output")
            .or_else(|| tool_response.get("content"))
            .map(paths_from_response_value)
            .unwrap_or_default(),
        serde_json::Value::String(s) => paths_from_newline_str(s),
        _ => vec![],
    };

    paths
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(|path| FileReference {
            path,
            action: FileAction::Read,
            lines_changed: None,
        })
        .collect()
}

/// Extract file references from a Grep tool.
///
/// Uses `tool_input.path` if present (the directory/file searched), then
/// also parses matched file paths from the response.
fn grep_refs(
    tool_input: &serde_json::Value,
    tool_response: &serde_json::Value,
) -> Vec<FileReference> {
    let mut paths: Vec<String> = Vec::new();

    // Direct path from tool_input (the search root)
    if let Some(p) = tool_input.get("path").and_then(|v| v.as_str()) {
        if !p.is_empty() {
            paths.push(p.to_owned());
        }
    }

    // Individual file paths from response lines (grep output format: "file:line:match")
    if let Some(text) = extract_text_from_response(tool_response) {
        for line in text.lines() {
            if let Some(colon_pos) = line.find(':') {
                let candidate = &line[..colon_pos];
                if (candidate.starts_with('/') || candidate.starts_with("./"))
                    && !paths.contains(&candidate.to_owned())
                {
                    paths.push(candidate.to_owned());
                }
            }
        }
    }

    paths
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(|path| FileReference {
            path,
            action: FileAction::Read,
            lines_changed: None,
        })
        .collect()
}

/// Parse paths from a JSON value that might be a string or array.
fn paths_from_response_value(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::String(s) => paths_from_newline_str(s),
        serde_json::Value::Array(arr) => arr
            .iter()
            .filter_map(|item| item.as_str())
            .map(str::to_owned)
            .collect(),
        _ => vec![],
    }
}

/// Split a newline-separated string into path tokens.
fn paths_from_newline_str(s: &str) -> Vec<String> {
    s.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Truncate the tool response to 1024 chars for the result summary.
fn summarize_tool_response(tool_response: &serde_json::Value) -> Option<String> {
    let text = extract_text_from_response(tool_response)?;
    if text.is_empty() {
        return None;
    }
    Some(text.chars().take(1024).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_file_ref_returns_empty_when_field_missing() {
        let input = serde_json::json!({});
        let refs = single_file_ref(&input, "file_path", FileAction::Read, None);
        assert!(refs.is_empty(), "expected no refs for missing field");
    }

    #[test]
    fn test_single_file_ref_returns_ref_when_field_present() {
        let input = serde_json::json!({ "file_path": "/src/main.rs" });
        let refs = single_file_ref(&input, "file_path", FileAction::Read, None);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].path, "/src/main.rs");
        assert_eq!(refs[0].action, FileAction::Read);
        assert_eq!(refs[0].lines_changed, None);
    }

    #[test]
    fn test_lines_for_write_counts_content_lines() {
        let input = serde_json::json!({ "content": "fn main() {\n    println!(\"hello\");\n}\n" });
        let (added, removed) = lines_for_write(&input);
        assert_eq!(added, Some(3));
        assert_eq!(removed, Some(0));
    }

    #[test]
    fn test_lines_for_write_returns_none_when_no_content() {
        let input = serde_json::json!({});
        let (added, removed) = lines_for_write(&input);
        assert_eq!(added, None);
        assert_eq!(removed, None);
    }

    #[test]
    fn test_lines_for_edit_counts_diff_lines_from_string_response() {
        let diff = "+++ new\n--- old\n+added line\n-removed line\n unchanged";
        let response = serde_json::Value::String(diff.to_owned());
        let (added, removed) = lines_for_edit(&response);
        assert_eq!(added, Some(1));
        assert_eq!(removed, Some(1));
    }

    #[test]
    fn test_lines_for_edit_returns_none_for_empty_response() {
        let response = serde_json::json!({});
        let (added, removed) = lines_for_edit(&response);
        assert_eq!(added, None);
        assert_eq!(removed, None);
    }

    #[test]
    fn test_multi_edit_refs_extracts_file_paths() {
        let input = serde_json::json!({
            "edits": [
                { "file_path": "/src/a.rs" },
                { "file_path": "/src/b.rs" }
            ]
        });
        let refs = multi_edit_refs(&input);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].path, "/src/a.rs");
        assert_eq!(refs[1].path, "/src/b.rs");
        assert!(refs.iter().all(|r| r.action == FileAction::Write));
    }

    #[test]
    fn test_multi_edit_refs_returns_empty_when_no_edits() {
        let input = serde_json::json!({});
        let refs = multi_edit_refs(&input);
        assert!(refs.is_empty());
    }

    #[test]
    fn test_glob_refs_from_array_response() {
        let response = serde_json::json!(["/src/a.rs", "/src/b.rs", "/src/c.rs"]);
        let refs = glob_refs(&response);
        assert_eq!(refs.len(), 3);
        assert!(refs.iter().all(|r| r.action == FileAction::Read));
        assert_eq!(refs[0].path, "/src/a.rs");
    }

    #[test]
    fn test_glob_refs_from_newline_string_response() {
        let response = serde_json::Value::String(
            "/src/a.rs\n/src/b.rs\n/src/c.rs".to_owned(),
        );
        let refs = glob_refs(&response);
        assert_eq!(refs.len(), 3);
    }

    #[test]
    fn test_glob_refs_from_object_with_output_field() {
        let response =
            serde_json::json!({ "output": "/src/a.rs\n/src/b.rs" });
        let refs = glob_refs(&response);
        assert_eq!(refs.len(), 2);
    }

    #[test]
    fn test_grep_refs_uses_tool_input_path() {
        let input = serde_json::json!({ "path": "/src" });
        let response = serde_json::json!({});
        let refs = grep_refs(&input, &response);
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].path, "/src");
    }

    #[test]
    fn test_grep_refs_extracts_file_paths_from_response_lines() {
        let input = serde_json::json!({});
        let response = serde_json::Value::String(
            "/src/main.rs:10: some match\n/src/lib.rs:42: other match".to_owned(),
        );
        let refs = grep_refs(&input, &response);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].path, "/src/main.rs");
        assert_eq!(refs[1].path, "/src/lib.rs");
    }

    #[test]
    fn test_grep_refs_deduplicates_paths() {
        let input = serde_json::json!({});
        let response = serde_json::Value::String(
            "/src/main.rs:10: first match\n/src/main.rs:20: second match".to_owned(),
        );
        let refs = grep_refs(&input, &response);
        assert_eq!(refs.len(), 1, "duplicate paths should be deduplicated");
    }

    #[test]
    fn test_extract_paths_from_bash_finds_absolute_paths() {
        let command = "cat /etc/hosts && ls /tmp";
        let paths = extract_paths_from_bash(command);
        assert_eq!(paths, vec!["/etc/hosts", "/tmp"]);
    }

    #[test]
    fn test_extract_paths_from_bash_finds_relative_paths() {
        let command = "cargo test ./src/lib.rs";
        let paths = extract_paths_from_bash(command);
        assert_eq!(paths, vec!["./src/lib.rs"]);
    }

    #[test]
    fn test_extract_paths_from_bash_limits_to_20_paths() {
        let many_paths: Vec<_> = (0..25).map(|i| format!("/path/{i}")).collect();
        let command = many_paths.join(" ");
        let paths = extract_paths_from_bash(&command);
        assert_eq!(paths.len(), 20, "should be limited to 20 paths");
    }

    #[test]
    fn test_extract_paths_from_bash_returns_empty_for_no_paths() {
        let paths = extract_paths_from_bash("echo hello world");
        assert!(paths.is_empty());
    }

    #[test]
    fn test_summarize_tool_response_truncates_to_1024_chars() {
        let long_text = "x".repeat(2048);
        let response = serde_json::Value::String(long_text);
        let summary = summarize_tool_response(&response).unwrap();
        assert_eq!(summary.len(), 1024);
    }

    #[test]
    fn test_summarize_tool_response_returns_none_for_empty() {
        let response = serde_json::json!({});
        assert!(summarize_tool_response(&response).is_none());
    }
}
