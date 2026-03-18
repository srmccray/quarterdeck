use anyhow::Result;
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{
    CoreEvent, CoreEventPayload, CoreEventType, UserPromptSubmitPayload,
};

use crate::normalizer::build_idempotency_key;

/// Normalize a UserPromptSubmit hook payload into a CoreEvent.
///
/// Claude Code stdin shape:
/// ```json
/// { "session_id": "abc123", "prompt": "Help me...", "token_count": 247 }
/// ```
pub fn normalize(
    session_id: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let prompt_text = input
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();

    let token_count = input
        .get("token_count")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let idempotency_key = build_idempotency_key(
        "claude-code",
        session_id,
        &CoreEventType::UserPromptSubmit,
        occurred_at,
    );

    Ok(CoreEvent {
        idempotency_key,
        source: "claude-code".to_owned(),
        session_key: session_id.to_owned(),
        event_type: CoreEventType::UserPromptSubmit,
        occurred_at,
        payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
            prompt_text,
            token_count,
        }),
        branch,
        cwd,
    })
}
