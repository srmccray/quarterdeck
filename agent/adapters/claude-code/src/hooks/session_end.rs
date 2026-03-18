use anyhow::Result;
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{
    CoreEvent, CoreEventPayload, CoreEventType, SessionEndPayload,
};

use crate::normalizer::build_idempotency_key;

/// Normalize a SessionEnd hook payload into a CoreEvent.
///
/// Claude Code stdin shape:
/// ```json
/// { "session_id": "abc123", "total_turns": 12 }
/// ```
pub fn normalize(
    session_id: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let total_turns = input
        .get("total_turns")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32);

    let idempotency_key = build_idempotency_key(
        "claude-code",
        session_id,
        &CoreEventType::SessionEnd,
        occurred_at,
    );

    Ok(CoreEvent {
        idempotency_key,
        source: "claude-code".to_owned(),
        session_key: session_id.to_owned(),
        event_type: CoreEventType::SessionEnd,
        occurred_at,
        payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns }),
        branch,
        cwd,
    })
}
