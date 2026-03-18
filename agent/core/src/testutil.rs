/// Test utilities for quarterdeck-core.
///
/// Available only when compiling tests (`#[cfg(test)]` in lib.rs).
use chrono::Utc;

use crate::{
    store::Store,
    types::{
        CoreEvent, CoreEventPayload, CoreEventType, PostToolUsePayload, UserPromptSubmitPayload,
    },
};

/// Create an in-memory store with all migrations applied.
/// Panics if setup fails — tests should not need to handle this.
pub async fn test_store() -> Store {
    Store::new_in_memory().await.expect("test_store: in-memory SQLite failed")
}

/// Builder for [`CoreEvent`] with sensible defaults.
///
/// # Example
/// ```no_run
/// use quarterdeck_core::testutil::EventBuilder;
///
/// let event = EventBuilder::new()
///     .session_key("test-session")
///     .tool_use("Write")
///     .build();
/// ```
pub struct EventBuilder {
    source: String,
    session_key: String,
    event_type: CoreEventType,
    payload: Option<CoreEventPayload>,
    branch: Option<String>,
    cwd: String,
    occurred_at_offset_ms: u64,
}

impl Default for EventBuilder {
    fn default() -> Self {
        Self {
            source: "claude-code".to_string(),
            session_key: "test-session".to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            payload: None,
            branch: Some("main".to_string()),
            cwd: "/tmp/test-project".to_string(),
            occurred_at_offset_ms: 0,
        }
    }
}

impl EventBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn session_key(mut self, key: &str) -> Self {
        self.session_key = key.to_string();
        self
    }

    pub fn source(mut self, source: &str) -> Self {
        self.source = source.to_string();
        self
    }

    pub fn branch(mut self, branch: Option<&str>) -> Self {
        self.branch = branch.map(str::to_string);
        self
    }

    pub fn cwd(mut self, cwd: &str) -> Self {
        self.cwd = cwd.to_string();
        self
    }

    /// Set the event type to `UserPromptSubmit` with the given prompt text.
    pub fn user_prompt(mut self, text: &str) -> Self {
        self.event_type = CoreEventType::UserPromptSubmit;
        self.payload = Some(CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
            prompt_text: text.to_string(),
            token_count: None,
        }));
        self
    }

    /// Set the event type to `PostToolUse` with the given tool name.
    pub fn tool_use(mut self, tool_name: &str) -> Self {
        self.event_type = CoreEventType::PostToolUse;
        self.payload = Some(CoreEventPayload::PostToolUse(PostToolUsePayload {
            tool_name: tool_name.to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: None,
            succeeded: true,
            has_errors: false,
            result_summary: None,
        }));
        self
    }

    /// Offset `occurred_at` by `ms` milliseconds from now.  Useful for
    /// generating ordered sequences in tests.
    pub fn offset_ms(mut self, ms: u64) -> Self {
        self.occurred_at_offset_ms = ms;
        self
    }

    pub fn build(self) -> CoreEvent {
        let occurred_at = Utc::now()
            + chrono::Duration::milliseconds(self.occurred_at_offset_ms as i64);

        let payload = self.payload.unwrap_or_else(|| {
            CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "default test prompt".to_string(),
                token_count: None,
            })
        });

        let idempotency_key = format!(
            "{}-{}-{}-{}",
            self.source,
            self.session_key,
            self.event_type,
            occurred_at.timestamp_millis(),
        );

        CoreEvent {
            idempotency_key,
            source: self.source,
            session_key: self.session_key,
            event_type: self.event_type,
            occurred_at,
            payload,
            branch: self.branch,
            cwd: self.cwd,
        }
    }
}

/// Build a minimal sequence of events that forms a single complete turn.
///
/// `tools` is a slice of tool names to include as `PostToolUse` events between
/// the `UserPromptSubmit` and the closing `SessionEnd`.
pub fn single_turn_sequence(session_key: &str, tools: &[&str]) -> Vec<CoreEvent> {
    let mut events = Vec::with_capacity(tools.len() + 2);

    events.push(
        EventBuilder::new()
            .session_key(session_key)
            .user_prompt("test prompt")
            .offset_ms(0)
            .build(),
    );

    for (i, tool) in tools.iter().enumerate() {
        events.push(
            EventBuilder::new()
                .session_key(session_key)
                .tool_use(tool)
                .offset_ms((i as u64 + 1) * 100)
                .build(),
        );
    }

    // SessionEnd closes the turn.
    let close_offset = (tools.len() as u64 + 2) * 100;
    events.push(CoreEvent {
        idempotency_key: format!(
            "claude-code-{session_key}-SessionEnd-{}",
            (Utc::now() + chrono::Duration::milliseconds(close_offset as i64))
                .timestamp_millis()
        ),
        source: "claude-code".to_string(),
        session_key: session_key.to_string(),
        event_type: CoreEventType::SessionEnd,
        occurred_at: Utc::now()
            + chrono::Duration::milliseconds(close_offset as i64),
        payload: CoreEventPayload::SessionEnd(crate::types::SessionEndPayload {
            total_turns: Some(1),
        }),
        branch: Some("main".to_string()),
        cwd: "/tmp/test-project".to_string(),
    });

    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_test_store_is_ready() {
        let store = test_store().await;
        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 0);
    }

    #[test]
    fn test_event_builder_defaults() {
        let event = EventBuilder::new().build();
        assert_eq!(event.source, "claude-code");
        assert_eq!(event.session_key, "test-session");
        assert!(!event.idempotency_key.is_empty());
    }

    #[test]
    fn test_event_builder_user_prompt() {
        let event = EventBuilder::new().user_prompt("fix the bug").build();
        assert_eq!(event.event_type, CoreEventType::UserPromptSubmit);
        if let CoreEventPayload::UserPromptSubmit(p) = &event.payload {
            assert_eq!(p.prompt_text, "fix the bug");
        } else {
            panic!("expected UserPromptSubmit payload");
        }
    }

    #[test]
    fn test_event_builder_tool_use() {
        let event = EventBuilder::new().tool_use("Read").build();
        assert_eq!(event.event_type, CoreEventType::PostToolUse);
        if let CoreEventPayload::PostToolUse(p) = &event.payload {
            assert_eq!(p.tool_name, "Read");
        } else {
            panic!("expected PostToolUse payload");
        }
    }

    #[test]
    fn test_single_turn_sequence_length() {
        let events = single_turn_sequence("seq-test", &["Read", "Write", "Bash"]);
        // UserPromptSubmit + 3 tool uses + SessionEnd = 5
        assert_eq!(events.len(), 5);
        assert_eq!(events[0].event_type, CoreEventType::UserPromptSubmit);
        assert_eq!(events[4].event_type, CoreEventType::SessionEnd);
    }

    #[test]
    fn test_single_turn_sequence_empty_tools() {
        let events = single_turn_sequence("empty-tools", &[]);
        // UserPromptSubmit + SessionEnd = 2
        assert_eq!(events.len(), 2);
    }
}
