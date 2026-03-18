-- Forward
CREATE TABLE events (
    id              TEXT PRIMARY KEY,           -- UUID v7
    source          TEXT NOT NULL,              -- 'claude-code'
    event_type      TEXT NOT NULL,              -- SessionStart | SessionEnd | PostToolUse | UserPromptSubmit | PreCompact
    session_key     TEXT NOT NULL,              -- tool-native session identifier (e.g. CLAUDE_SESSION_ID)
    payload         TEXT NOT NULL,              -- JSON blob, normalized from hook stdin
    occurred_at     TEXT NOT NULL,              -- ISO 8601 UTC
    idempotency_key TEXT NOT NULL UNIQUE,       -- deterministic dedup key from adapter
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX events_session_key_idx ON events(session_key);
CREATE INDEX events_occurred_at_idx ON events(occurred_at);
CREATE INDEX events_event_type_idx  ON events(event_type);
