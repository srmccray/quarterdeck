use anyhow::Result;
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{
    CoreEvent, CoreEventPayload, CoreEventType, PreCompactPayload,
};

use crate::normalizer::build_idempotency_key;

/// Normalize a PreCompact hook payload into a CoreEvent.
///
/// Claude Code stdin shape:
/// ```json
/// { "session_id": "abc123", "context_tokens": 195000 }
/// ```
pub fn normalize(
    session_id: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let context_tokens = input
        .get("context_tokens")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let idempotency_key = build_idempotency_key(
        "claude-code",
        session_id,
        &CoreEventType::PreCompact,
        occurred_at,
    );

    Ok(CoreEvent {
        idempotency_key,
        source: "claude-code".to_owned(),
        session_key: session_id.to_owned(),
        event_type: CoreEventType::PreCompact,
        occurred_at,
        payload: CoreEventPayload::PreCompact(PreCompactPayload { context_tokens }),
        branch,
        cwd,
    })
}
