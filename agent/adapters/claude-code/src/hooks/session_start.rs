use anyhow::Result;
use chrono::{DateTime, Utc};
use quarterdeck_core::types::{
    CoreEvent, CoreEventPayload, CoreEventType, SessionStartPayload,
};

use crate::normalizer::build_idempotency_key;

/// Normalize a SessionStart hook payload into a CoreEvent.
///
/// Claude Code stdin shape:
/// ```json
/// { "session_id": "abc123", "model": "claude-opus-4-5" }
/// ```
pub fn normalize(
    session_id: &str,
    input: &serde_json::Value,
    occurred_at: DateTime<Utc>,
    branch: Option<String>,
    cwd: String,
) -> Result<CoreEvent> {
    let model = input
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    let idempotency_key = build_idempotency_key(
        "claude-code",
        session_id,
        &CoreEventType::SessionStart,
        occurred_at,
    );

    Ok(CoreEvent {
        idempotency_key,
        source: "claude-code".to_owned(),
        session_key: session_id.to_owned(),
        event_type: CoreEventType::SessionStart,
        occurred_at,
        payload: CoreEventPayload::SessionStart(SessionStartPayload { model }),
        branch,
        cwd,
    })
}
