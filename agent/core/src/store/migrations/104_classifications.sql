-- Forward
CREATE TABLE classifications (
    id                      TEXT PRIMARY KEY,   -- UUID v7
    turn_id                 TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
    category_id             TEXT NOT NULL REFERENCES classification_categories(id),
    confidence              REAL NOT NULL,      -- 0.0 to 1.0
    method                  TEXT NOT NULL,      -- 'heuristic' (Phase 1), 'ml' (Phase 5)
    runner_up_category_id   TEXT REFERENCES classification_categories(id),
    runner_up_confidence    REAL,
    evidence                TEXT,               -- JSON array of human-readable evidence strings
    created_at              TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),

    UNIQUE(turn_id, method)
);

CREATE INDEX classifications_turn_id_idx    ON classifications(turn_id);
CREATE INDEX classifications_category_id_idx ON classifications(category_id);
