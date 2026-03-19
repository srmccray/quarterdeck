use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{CoreEvent, CoreEventType};

use crate::hooks;

/// Raw JSON received from Claude Code hooks via stdin.
///
/// All 5 hook types share `session_id`. The `hook_type` field is optional here
/// because callers typically supply it from a CLI subcommand argument rather than
/// the JSON body. The remaining fields are kept as an opaque `serde_json::Value`
/// and dispatched to the per-hook normalizer.
#[derive(Debug, serde::Deserialize)]
pub struct ClaudeCodeHookInput {
    pub session_id: String,
    /// Present when the hook type is embedded in the payload. Usually supplied
    /// by the CLI command name instead (e.g. `quarterdeck hook post-tool-use`).
    pub hook_type: Option<String>,
    #[serde(flatten)]
    pub payload: serde_json::Value,
}

/// Normalize a raw Claude Code hook payload into a [`CoreEvent`].
///
/// `hook_type` must be one of the five Claude Code hook names (case-insensitive,
/// hyphen or underscore separated):
/// - `SessionStart` / `session_start` / `session-start`
/// - `SessionEnd`  / `session_end`  / `session-end`
/// - `PostToolUse` / `post_tool_use` / `post-tool-use`
/// - `UserPromptSubmit` / `user_prompt_submit` / `user-prompt-submit`
/// - `PreCompact` / `pre_compact` / `pre-compact`
///
/// `input` is the full parsed JSON body from stdin (including `session_id`).
///
/// `occurred_at` is the wall-clock time of the hook invocation. Callers should
/// capture this _before_ any async work so the timestamp is as close as possible
/// to when the event actually occurred.
pub fn normalize(
    hook_type: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let session_id = input
        .get("session_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("missing required field 'session_id'"))?;

    match canonicalize_hook_type(hook_type) {
        "session_start" => {
            hooks::session_start::normalize(session_id, input, occurred_at, branch, cwd)
        }
        "session_end" => {
            hooks::session_end::normalize(session_id, input, occurred_at, branch, cwd)
        }
        "post_tool_use" => {
            hooks::post_tool_use::normalize(session_id, input, occurred_at, branch, cwd)
        }
        "user_prompt_submit" => hooks::user_prompt_submit::normalize(
            session_id,
            input,
            occurred_at,
            branch,
            cwd,
        ),
        "pre_compact" => {
            hooks::pre_compact::normalize(session_id, input, occurred_at, branch, cwd)
        }
        other => Err(anyhow!("unknown hook type: '{other}'")),
    }
}

/// Build the deterministic idempotency key used on all CoreEvent instances.
///
/// Format: `"{source}-{session_key}-{event_type}-{occurred_at_unix_ms}"`
/// Example: `"claude-code-abc123-PostToolUse-1741200000000"`
pub fn build_idempotency_key(
    source: &str,
    session_key: &str,
    event_type: &CoreEventType,
    occurred_at: DateTime<Utc>,
) -> String {
    format!(
        "{source}-{session_key}-{event_type}-{}",
        occurred_at.timestamp_millis()
    )
}

/// Normalise the hook type string to a canonical snake_case identifier.
///
/// Accepts PascalCase (`PostToolUse`), kebab-case (`post-tool-use`), and
/// snake_case (`post_tool_use`) forms.
fn canonicalize_hook_type(raw: &str) -> &str {
    // Fast path: already canonical
    match raw {
        "session_start" | "session_end" | "post_tool_use" | "user_prompt_submit"
        | "pre_compact" => return raw,
        _ => {}
    }
    // Static alias table for the common PascalCase and kebab-case forms.
    match raw {
        "SessionStart" | "session-start" => "session_start",
        "SessionEnd" | "session-end" => "session_end",
        "PostToolUse" | "post-tool-use" => "post_tool_use",
        "UserPromptSubmit" | "user-prompt-submit" => "user_prompt_submit",
        "PreCompact" | "pre-compact" => "pre_compact",
        // Fall through — caller gets "unknown hook type" error
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use quarterdeck_core::types::{CoreEventPayload, FileAction};

    fn fixed_time() -> DateTime<Utc> {
        Utc.timestamp_millis_opt(1_741_200_000_000).unwrap()
    }

    // ── SessionStart ──────────────────────────────────────────────────────────

    #[test]
    fn test_session_start_normalizes_correctly() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "model": "claude-opus-4-5"
        });
        let event =
            normalize("SessionStart", &input, fixed_time(), None, "/work".into())
                .unwrap();
        assert_eq!(event.source, "claude-code");
        assert_eq!(event.session_key, "sess-01");
        assert_eq!(event.event_type, CoreEventType::SessionStart);
        assert_eq!(event.cwd, "/work");
        match event.payload {
            CoreEventPayload::SessionStart(p) => {
                assert_eq!(p.model.as_deref(), Some("claude-opus-4-5"))
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_session_start_handles_missing_model() {
        let input = serde_json::json!({ "session_id": "sess-02" });
        let event =
            normalize("session-start", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::SessionStart(p) => assert!(p.model.is_none()),
            _ => panic!("unexpected payload variant"),
        }
    }

    // ── SessionEnd ────────────────────────────────────────────────────────────

    #[test]
    fn test_session_end_normalizes_correctly() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "total_turns": 12
        });
        let event =
            normalize("SessionEnd", &input, fixed_time(), None, "/work".into())
                .unwrap();
        assert_eq!(event.event_type, CoreEventType::SessionEnd);
        match event.payload {
            CoreEventPayload::SessionEnd(p) => assert_eq!(p.total_turns, Some(12)),
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_session_end_handles_missing_total_turns() {
        let input = serde_json::json!({ "session_id": "sess-01" });
        let event =
            normalize("session_end", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::SessionEnd(p) => assert!(p.total_turns.is_none()),
            _ => panic!("unexpected payload variant"),
        }
    }

    // ── UserPromptSubmit ──────────────────────────────────────────────────────

    #[test]
    fn test_user_prompt_submit_normalizes_correctly() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "prompt": "Help me debug this.",
            "token_count": 247
        });
        let event = normalize(
            "UserPromptSubmit",
            &input,
            fixed_time(),
            None,
            "/work".into(),
        )
        .unwrap();
        assert_eq!(event.event_type, CoreEventType::UserPromptSubmit);
        match event.payload {
            CoreEventPayload::UserPromptSubmit(p) => {
                assert_eq!(p.prompt_text, "Help me debug this.");
                assert_eq!(p.token_count, Some(247));
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_user_prompt_submit_handles_missing_fields() {
        let input = serde_json::json!({ "session_id": "sess-01" });
        let event = normalize(
            "user-prompt-submit",
            &input,
            fixed_time(),
            None,
            "/work".into(),
        )
        .unwrap();
        match event.payload {
            CoreEventPayload::UserPromptSubmit(p) => {
                assert_eq!(p.prompt_text, "");
                assert!(p.token_count.is_none());
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    // ── PreCompact ────────────────────────────────────────────────────────────

    #[test]
    fn test_pre_compact_normalizes_correctly() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "context_tokens": 195000
        });
        let event =
            normalize("PreCompact", &input, fixed_time(), None, "/work".into())
                .unwrap();
        assert_eq!(event.event_type, CoreEventType::PreCompact);
        match event.payload {
            CoreEventPayload::PreCompact(p) => {
                assert_eq!(p.context_tokens, Some(195000))
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    // ── PostToolUse ───────────────────────────────────────────────────────────

    #[test]
    fn test_post_tool_use_read_tool_extracts_file_reference() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Read",
            "tool_use_id": "toolu_abc",
            "tool_input": { "file_path": "/src/main.rs" },
            "tool_response": {},
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert_eq!(p.tool_name, "Read");
                assert_eq!(p.file_references.len(), 1);
                assert_eq!(p.file_references[0].path, "/src/main.rs");
                assert_eq!(p.file_references[0].action, FileAction::Read);
                assert!(p.succeeded);
                assert!(!p.has_errors);
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_write_tool_extracts_file_reference_with_action_create() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Write",
            "tool_input": {
                "file_path": "/src/new_file.rs",
                "content": "fn main() {}\nfn helper() {}\n"
            },
            "tool_response": {},
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert_eq!(p.file_references.len(), 1);
                assert_eq!(p.file_references[0].action, FileAction::Create);
                assert_eq!(p.lines_added, Some(2));
                assert_eq!(p.lines_removed, Some(0));
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_edit_tool_extracts_file_reference_with_action_write() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Edit",
            "tool_input": {
                "file_path": "/src/lib.rs",
                "old_string": "old line\nextra old line",
                "new_string": "new line"
            },
            "tool_response": {},
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert_eq!(p.file_references[0].action, FileAction::Write);
                assert_eq!(p.lines_added, Some(1), "new_string has 1 line");
                assert_eq!(p.lines_removed, Some(2), "old_string has 2 lines");
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_bash_tool_includes_command() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test" },
            "tool_response": {},
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert_eq!(p.bash_command.as_deref(), Some("cargo test"));
                // No file paths in "cargo test"
                assert!(p.file_references.is_empty());
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_glob_tool_produces_multiple_file_references() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Glob",
            "tool_input": { "pattern": "**/*.rs" },
            "tool_response": ["/src/a.rs", "/src/b.rs", "/src/c.rs"],
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert_eq!(p.file_references.len(), 3);
                assert!(p.file_references.iter().all(|r| r.action == FileAction::Read));
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_grep_tool_produces_file_references() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Grep",
            "tool_input": { "path": "/src" },
            "tool_response": "/src/main.rs:10: match\n/src/lib.rs:5: other",
            "is_error": false
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                // /src from tool_input, /src/main.rs and /src/lib.rs from response
                assert!(p.file_references.len() >= 2);
                assert!(p.file_references.iter().all(|r| r.action == FileAction::Read));
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    #[test]
    fn test_post_tool_use_is_error_true_sets_succeeded_false() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "tool_name": "Bash",
            "tool_input": { "command": "exit 1" },
            "tool_response": {},
            "is_error": true
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/work".into())
                .unwrap();
        match event.payload {
            CoreEventPayload::PostToolUse(p) => {
                assert!(!p.succeeded);
                assert!(p.has_errors);
            }
            _ => panic!("unexpected payload variant"),
        }
    }

    // ── Tool name → FileAction mapping ────────────────────────────────────────

    #[test]
    fn test_tool_name_mapping_read_produces_read_action() {
        let input = serde_json::json!({
            "session_id": "s",
            "tool_name": "Read",
            "tool_input": { "file_path": "/f.rs" },
            "tool_response": {}
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/".into()).unwrap();
        let CoreEventPayload::PostToolUse(p) = event.payload else {
            panic!()
        };
        assert_eq!(p.file_references[0].action, FileAction::Read);
    }

    #[test]
    fn test_tool_name_mapping_write_produces_create_action() {
        let input = serde_json::json!({
            "session_id": "s",
            "tool_name": "Write",
            "tool_input": { "file_path": "/f.rs", "content": "x\n" },
            "tool_response": {}
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/".into()).unwrap();
        let CoreEventPayload::PostToolUse(p) = event.payload else {
            panic!()
        };
        assert_eq!(p.file_references[0].action, FileAction::Create);
    }

    #[test]
    fn test_tool_name_mapping_edit_produces_write_action() {
        let input = serde_json::json!({
            "session_id": "s",
            "tool_name": "Edit",
            "tool_input": { "file_path": "/f.rs" },
            "tool_response": {}
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/".into()).unwrap();
        let CoreEventPayload::PostToolUse(p) = event.payload else {
            panic!()
        };
        assert_eq!(p.file_references[0].action, FileAction::Write);
    }

    #[test]
    fn test_tool_name_mapping_bash_produces_execute_action_for_paths() {
        let input = serde_json::json!({
            "session_id": "s",
            "tool_name": "Bash",
            "tool_input": { "command": "chmod +x /bin/script.sh" },
            "tool_response": {}
        });
        let event =
            normalize("PostToolUse", &input, fixed_time(), None, "/".into()).unwrap();
        let CoreEventPayload::PostToolUse(p) = event.payload else {
            panic!()
        };
        assert_eq!(p.file_references[0].action, FileAction::Execute);
    }

    // ── Idempotency key determinism ───────────────────────────────────────────

    #[test]
    fn test_idempotency_key_is_deterministic_for_same_input() {
        let input = serde_json::json!({
            "session_id": "sess-01",
            "model": "claude-opus-4-5"
        });
        let t = fixed_time();
        let event1 =
            normalize("SessionStart", &input, t, None, "/work".into()).unwrap();
        let event2 =
            normalize("SessionStart", &input, t, None, "/work".into()).unwrap();
        assert_eq!(
            event1.idempotency_key, event2.idempotency_key,
            "same input must produce the same idempotency key"
        );
    }

    #[test]
    fn test_idempotency_key_format() {
        let t = fixed_time();
        let key = build_idempotency_key("claude-code", "sess-01", &CoreEventType::SessionStart, t);
        assert_eq!(key, "claude-code-sess-01-SessionStart-1741200000000");
    }

    #[test]
    fn test_idempotency_key_differs_for_different_timestamps() {
        let input = serde_json::json!({ "session_id": "sess-01" });
        let t1 = Utc.timestamp_millis_opt(1_000_000).unwrap();
        let t2 = Utc.timestamp_millis_opt(2_000_000).unwrap();
        let e1 = normalize("SessionEnd", &input, t1, None, "/".into()).unwrap();
        let e2 = normalize("SessionEnd", &input, t2, None, "/".into()).unwrap();
        assert_ne!(e1.idempotency_key, e2.idempotency_key);
    }

    // ── Error handling ────────────────────────────────────────────────────────

    #[test]
    fn test_missing_session_id_returns_error() {
        let input = serde_json::json!({ "model": "claude-opus-4-5" });
        let result = normalize("SessionStart", &input, fixed_time(), None, "/".into());
        assert!(result.is_err(), "missing session_id should return an error");
    }

    #[test]
    fn test_unknown_hook_type_returns_error() {
        let input = serde_json::json!({ "session_id": "sess-01" });
        let result =
            normalize("UnknownHook", &input, fixed_time(), None, "/".into());
        assert!(result.is_err(), "unknown hook type should return an error");
    }

    #[test]
    fn test_hook_type_aliases_all_resolve() {
        let input = serde_json::json!({ "session_id": "sess-01" });
        let t = fixed_time();
        let aliases = [
            "SessionStart",
            "session-start",
            "session_start",
            "SessionEnd",
            "session-end",
            "session_end",
            "PostToolUse",
            "post-tool-use",
            "post_tool_use",
            "UserPromptSubmit",
            "user-prompt-submit",
            "user_prompt_submit",
            "PreCompact",
            "pre-compact",
            "pre_compact",
        ];
        for alias in aliases {
            let result = normalize(alias, &input, t, None, "/".into());
            assert!(
                result.is_ok(),
                "alias '{alias}' should resolve without error"
            );
        }
    }
}
