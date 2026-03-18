-- Forward
-- Persistent agent state: pause/resume, configuration.
CREATE TABLE agent_state (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

INSERT INTO agent_state (key, value) VALUES
    ('paused',      'false'),
    ('agent_salt',  '');  -- populated on first init with 64 hex chars
