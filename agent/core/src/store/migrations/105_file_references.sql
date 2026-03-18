-- Forward
CREATE TABLE file_references (
    id              TEXT PRIMARY KEY,   -- UUID v7
    turn_id         TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    event_id        TEXT NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    path_hash       TEXT NOT NULL,      -- SHA-256 of absolute path
    path_cleartext  TEXT,               -- nullable; stored when not paused and path not ignored
    tool_name       TEXT NOT NULL,      -- which tool produced this reference
    action          TEXT NOT NULL,      -- 'read' | 'write' | 'create' | 'delete' | 'execute'
    lines_changed   INTEGER,            -- for write/create actions; NULL for read/execute
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX file_references_turn_id_idx    ON file_references(turn_id);
CREATE INDEX file_references_session_id_idx ON file_references(session_id);
CREATE INDEX file_references_path_hash_idx  ON file_references(path_hash);
