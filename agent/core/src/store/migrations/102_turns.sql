-- Forward
CREATE TABLE turns (
    id              TEXT PRIMARY KEY,           -- UUID v7
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    ordinal         INTEGER NOT NULL,           -- 1-based within session
    started_at      TEXT NOT NULL,              -- ISO 8601 UTC (UserPromptSubmit timestamp)
    ended_at        TEXT,                       -- ISO 8601 UTC (next UserPromptSubmit or SessionEnd)
    duration_ms     INTEGER,                    -- derived: ended_at - started_at
    event_count     INTEGER NOT NULL DEFAULT 0, -- tool use events within this turn
    tool_stats      TEXT NOT NULL DEFAULT '{}', -- JSON: ToolStats struct
    intent_label    TEXT,                       -- structured intent e.g. "debugging:auth-flow" (Phase 2+)
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),

    UNIQUE(session_id, ordinal)
);

CREATE INDEX turns_session_id_idx  ON turns(session_id);
CREATE INDEX turns_started_at_idx  ON turns(started_at);
