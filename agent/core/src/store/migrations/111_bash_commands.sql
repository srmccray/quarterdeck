CREATE TABLE bash_commands (
    id              TEXT PRIMARY KEY,
    turn_id         TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    event_id        TEXT NOT NULL,
    command         TEXT NOT NULL,
    succeeded       INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_bash_commands_turn_id ON bash_commands(turn_id);
CREATE INDEX idx_bash_commands_session_id ON bash_commands(session_id);
