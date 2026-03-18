-- Forward
-- Raw prompts are stored in a separate table for independent retention management.
-- In Phase 1, no retention policy is enforced (local only). The table structure
-- mirrors Phase 2's server schema so local inspection tools work against the same shape.
CREATE TABLE raw_prompts (
    id          TEXT PRIMARY KEY,   -- UUID v7
    turn_id     TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    prompt_text TEXT NOT NULL,      -- raw prompt text from UserPromptSubmit
    captured_at TEXT NOT NULL,      -- ISO 8601 UTC
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX raw_prompts_turn_id_idx    ON raw_prompts(turn_id);
CREATE INDEX raw_prompts_session_id_idx ON raw_prompts(session_id);
