-- Forward
CREATE TABLE sessions (
    id              TEXT PRIMARY KEY,           -- UUID v7
    source          TEXT NOT NULL,              -- 'claude-code'
    session_key     TEXT NOT NULL UNIQUE,       -- tool-native session identifier
    started_at      TEXT,                       -- ISO 8601 UTC, set on SessionStart
    ended_at        TEXT,                       -- ISO 8601 UTC, set on SessionEnd
    branch          TEXT,                       -- git branch at session start
    cwd             TEXT,                       -- working directory at session start
    event_count     INTEGER NOT NULL DEFAULT 0,
    turn_count      INTEGER NOT NULL DEFAULT 0,
    active_seconds  INTEGER NOT NULL DEFAULT 0,
    compact_count   INTEGER NOT NULL DEFAULT 0, -- number of PreCompact events in this session
    tool_stats      TEXT NOT NULL DEFAULT '{}', -- JSON: aggregated tool_stats across turns
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX sessions_started_at_idx ON sessions(started_at);
CREATE INDEX sessions_source_idx     ON sessions(source);
