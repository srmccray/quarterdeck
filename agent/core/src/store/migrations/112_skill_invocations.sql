CREATE TABLE IF NOT EXISTS skill_invocations (
    id          TEXT PRIMARY KEY,
    turn_id     TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    skill_name  TEXT NOT NULL,
    skill_args  TEXT,
    captured_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS skill_invocations_turn_id_idx ON skill_invocations(turn_id);
CREATE INDEX IF NOT EXISTS skill_invocations_session_id_idx ON skill_invocations(session_id);
CREATE INDEX IF NOT EXISTS skill_invocations_skill_name_idx ON skill_invocations(skill_name);
