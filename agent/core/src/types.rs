use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The single type crossing the adapter → core boundary.
/// Adapters produce CoreEvents; core consumes them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreEvent {
    /// Stable identifier for deduplication. Set by the adapter.
    /// Format: "{source}-{session_key}-{event_type}-{occurred_at_unix_ms}"
    /// This is not a UUID — it is deterministic so the same hook invocation
    /// always produces the same id (idempotency for future delivery loop).
    pub idempotency_key: String,

    /// Source adapter identifier. Lowercase, hyphenated.
    pub source: String, // "claude-code"

    /// Session identifier from the tool's native context.
    pub session_key: String, // CLAUDE_SESSION_ID from env

    /// Event classification.
    pub event_type: CoreEventType,

    /// When the event occurred (from hook context, not wall clock).
    pub occurred_at: DateTime<Utc>,

    /// Type-specific payload.
    pub payload: CoreEventPayload,

    /// Git branch at time of event. None if not in a git repo.
    pub branch: Option<String>,

    /// Working directory (absolute path).
    pub cwd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoreEventType {
    SessionStart,
    SessionEnd,
    PostToolUse,
    UserPromptSubmit,
    PreCompact,
}

impl std::fmt::Display for CoreEventType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionStart => write!(f, "SessionStart"),
            Self::SessionEnd => write!(f, "SessionEnd"),
            Self::PostToolUse => write!(f, "PostToolUse"),
            Self::UserPromptSubmit => write!(f, "UserPromptSubmit"),
            Self::PreCompact => write!(f, "PreCompact"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEventPayload {
    SessionStart(SessionStartPayload),
    SessionEnd(SessionEndPayload),
    PostToolUse(PostToolUsePayload),
    UserPromptSubmit(UserPromptSubmitPayload),
    PreCompact(PreCompactPayload),
}

// ── Payload shapes ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionStartPayload {
    /// Model name if available (e.g. "claude-opus-4-5").
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEndPayload {
    /// Total turns in the session as reported by the tool.
    pub total_turns: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostToolUsePayload {
    pub tool_name: String,
    pub tool_use_id: Option<String>,

    /// File paths touched by this tool invocation. Populated by the adapter
    /// when the tool_name indicates file access (Read, Write, Edit, etc.).
    pub file_references: Vec<FileReference>,

    /// For Write/Edit tools: lines added and removed.
    pub lines_added: Option<i32>,
    pub lines_removed: Option<i32>,

    /// For Bash tool: the command executed (truncated to 512 chars).
    pub bash_command: Option<String>,

    /// Whether the tool invocation appeared to succeed (exit code 0 / no error).
    pub succeeded: bool,

    /// Whether the tool produced an error. Derived: `!succeeded`.
    pub has_errors: bool,

    /// Raw tool result summary (truncated to 1024 chars). Used for evidence generation.
    pub result_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReference {
    pub path: String, // absolute path
    pub action: FileAction,
    pub lines_changed: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileAction {
    Read,
    Write,
    Create,
    Delete,
    Execute, // for Bash invocations that reference a file path
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserPromptSubmitPayload {
    /// Raw prompt text. Stored locally. Never transmitted in Phase 1.
    pub prompt_text: String,

    /// Token count if available from the hook context.
    pub token_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreCompactPayload {
    /// Approximate context size before compact, in tokens.
    pub context_tokens: Option<u32>,
}

// ── ToolStats ────────────────────────────────────────────────────────────────

/// Aggregated statistics computed from PostToolUse events within a turn.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ToolStats {
    /// Total tool invocations in this turn.
    pub total_tool_calls: u32,

    /// Number of Write/Edit/Create tool invocations in this turn.
    pub write_count: u32,

    /// Number of Read tool invocations in this turn.
    pub read_count: u32,

    /// Number of Bash tool invocations in this turn.
    pub bash_count: u32,

    /// Tool call counts by tool name.
    pub tool_counts: HashMap<String, u32>,

    /// Ratio of write/create/delete file actions to total file references.
    /// 0.0 = all reads, 1.0 = all writes.
    pub write_ratio: f32,

    /// Ratio of Read tool calls to total file-accessing tool calls.
    pub read_ratio: f32,

    /// Ratio of Bash invocations to total tool calls.
    pub bash_ratio: f32,

    /// Whether any Bash command appeared to be a test runner.
    /// Detection: command contains "test", "spec", "jest", "pytest", "cargo test",
    /// "go test", "rspec", "mocha", "vitest", "bun test".
    pub has_test_commands: bool,

    /// Whether any Bash command appeared to be a build/compile step.
    /// Detection: command contains "cargo build", "npm run build", "make",
    /// "go build", "tsc", "webpack", "vite build".
    pub has_build_commands: bool,

    /// Whether any Read tool invocation targeted a file matching doc patterns.
    /// Detection: path ends in .md, .txt, .rst, .adoc, README*, CHANGELOG*, LICENSE*.
    pub has_doc_reads: bool,

    /// Whether any Write/Edit/Create targeted a doc-pattern file.
    pub has_doc_writes: bool,

    /// Ratio of doc write/create file actions to all write/create file actions.
    /// 1.0 means ALL writes were to doc files; 0.0 means none were (or there were no writes).
    pub doc_write_ratio: f32,

    /// Raw count of write/create file actions that targeted doc-pattern files.
    /// Used to recompute `doc_write_ratio` incrementally. Not exposed to classifiers directly.
    pub doc_write_count: u32,

    /// Whether any file reference was in a test directory.
    /// Detection: path components contain "test", "tests", "spec", "__tests__", "fixtures".
    pub has_test_file_refs: bool,

    /// Whether any Bash command appeared to be a task/issue management operation.
    /// Detection: action verb (create, close, update, assign, comment, etc.) paired
    /// with a domain noun (issue, task, ticket, epic, sprint, backlog, tack, etc.).
    pub has_task_management_commands: bool,

    /// Whether any Bash command was a git operation (push, pull, commit, status,
    /// log, diff, fetch, merge, rebase, checkout, branch, stash, tag, show).
    /// Detection: bash_command starts with "git ".
    #[serde(default)]
    pub has_git_commands: bool,

    /// Whether any Bash command was a package install operation.
    /// Detection: command starts with or contains "cargo install", "make install",
    /// "npm install", or "pip install".
    #[serde(default)]
    pub has_install_commands: bool,

    /// Whether any tool invocation in this turn had errors.
    pub has_errors: bool,

    /// Total unique files referenced (by path_hash).
    pub unique_file_count: u32,

    /// Total lines changed (write + create actions).
    pub total_lines_changed: i32,

    /// Number of Agent tool invocations in this turn.
    /// Counts subagent dispatches from the primary Claude Code session.
    /// Only the invocation count is available — agent type and prompt are
    /// not exposed in the PostToolUse hook payload.
    #[serde(default)]
    pub agent_invocation_count: u32,
}

// ── Domain row types (for store queries) ─────────────────────────────────────

/// A stored session record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub source: String,
    pub session_key: String,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub event_count: i64,
    pub turn_count: i64,
    pub active_seconds: i64,
    pub compact_count: i64,
    pub tool_stats: ToolStats,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A stored turn record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub id: String,
    pub session_id: String,
    pub ordinal: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<i64>,
    pub event_count: i64,
    pub tool_stats: ToolStats,
    pub intent_label: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// A stored classification record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Classification {
    pub id: String,
    pub turn_id: String,
    pub category_id: String,
    pub confidence: f64,
    pub method: String,
    pub runner_up_category_id: Option<String>,
    pub runner_up_confidence: Option<f64>,
    pub evidence: Vec<String>,
    pub notes: Option<String>,
    pub classifier_version: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// A stored bash command record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BashCommand {
    pub id: String,
    pub turn_id: String,
    pub session_id: String,
    pub event_id: String,
    pub command: String,
    pub succeeded: bool,
    pub created_at: DateTime<Utc>,
}

/// A file reference row for batch insertion.
#[derive(Debug, Clone)]
pub struct FileReferenceRow {
    pub turn_id: String,
    pub session_id: String,
    pub event_id: String,
    pub path_hash: String,
    pub path_cleartext: Option<String>,
    pub tool_name: String,
    pub action: String,
    pub lines_changed: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test: ToolStats deserialized from JSON that pre-dates the
    /// `has_task_management_commands`, `doc_write_ratio`, and `doc_write_count`
    /// fields must succeed and default missing fields to their zero values.
    #[test]
    fn tool_stats_deserialize_legacy_json_missing_new_fields() {
        let legacy_json = r#"{
            "total_tool_calls": 0,
            "write_count": 0,
            "read_count": 0,
            "bash_count": 0,
            "tool_counts": {},
            "write_ratio": 0.0,
            "read_ratio": 0.0,
            "bash_ratio": 0.0,
            "has_test_commands": false,
            "has_build_commands": false,
            "has_doc_reads": false,
            "has_doc_writes": false,
            "has_test_file_refs": false,
            "has_errors": false,
            "unique_file_count": 0,
            "total_lines_changed": 0
        }"#;

        let stats: ToolStats =
            serde_json::from_str(legacy_json).expect("parsing tool_stats JSON");

        assert!(!stats.has_task_management_commands);
        assert_eq!(stats.doc_write_ratio, 0.0);
        assert_eq!(stats.doc_write_count, 0);
        assert_eq!(
            stats.agent_invocation_count, 0,
            "agent_invocation_count must default to 0 when absent from JSON"
        );
        assert!(
            !stats.has_git_commands,
            "has_git_commands must default to false when absent from JSON"
        );
        assert!(
            !stats.has_install_commands,
            "has_install_commands must default to false when absent from JSON"
        );
    }
}
