# Agent Core Contracts

Covers: `agent/core/src/types.rs`, `agent/core/src/store/mod.rs`,
`agent/core/src/agent.rs`, `agent/core/src/turn_detector.rs`

---

## Types Produced

### `CoreEvent`

The single type crossing the adapter-to-core boundary. Adapters produce
`CoreEvent`s; core consumes them.

```
CoreEvent {
    idempotency_key: String,   // "{source}-{session_key}-{event_type}-{occurred_at_unix_ms}"
    source:          String,   // e.g. "claude-code"
    session_key:     String,   // native session ID from the tool's context
    event_type:      CoreEventType,
    occurred_at:     DateTime<Utc>,
    payload:         CoreEventPayload,
    branch:          Option<String>,
    cwd:             String,   // absolute path
}
```

### `CoreEventType` (enum)

Serde: `rename_all = "snake_case"`

```
CoreEventType::SessionStart
CoreEventType::SessionEnd
CoreEventType::PostToolUse
CoreEventType::UserPromptSubmit
CoreEventType::PreCompact
```

### `CoreEventPayload` (enum)

Serde: `tag = "type"`, `rename_all = "snake_case"`

```
CoreEventPayload::SessionStart(SessionStartPayload)
CoreEventPayload::SessionEnd(SessionEndPayload)
CoreEventPayload::PostToolUse(PostToolUsePayload)
CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload)
CoreEventPayload::PreCompact(PreCompactPayload)
```

### `SessionStartPayload`

```
SessionStartPayload {
    model: Option<String>,   // e.g. "claude-opus-4-5"
}
```

### `SessionEndPayload`

```
SessionEndPayload {
    total_turns: Option<u32>,
}
```

### `PostToolUsePayload`

```
PostToolUsePayload {
    tool_name:       String,
    tool_use_id:     Option<String>,
    file_references: Vec<FileReference>,
    lines_added:     Option<i32>,
    lines_removed:   Option<i32>,
    bash_command:    Option<String>,   // truncated to 512 chars
    succeeded:       bool,
    has_errors:      bool,             // derived: !succeeded
    result_summary:  Option<String>,   // truncated to 1024 chars
}
```

### `UserPromptSubmitPayload`

```
UserPromptSubmitPayload {
    prompt_text:  String,        // raw prompt text; stored locally, never transmitted in Phase 1
    token_count:  Option<u32>,
}
```

### `PreCompactPayload`

```
PreCompactPayload {
    context_tokens: Option<u32>,
}
```

### `FileReference`

```
FileReference {
    path:          String,         // absolute path
    action:        FileAction,
    lines_changed: Option<i32>,
}
```

### `FileAction` (enum)

Serde: `rename_all = "snake_case"`

```
FileAction::Read
FileAction::Write
FileAction::Create
FileAction::Delete
FileAction::Execute
```

### `ToolStats`

Aggregated statistics computed from `PostToolUse` events within a turn.

```
ToolStats {
    total_tool_calls:   u32,
    write_count:        u32,
    read_count:         u32,
    bash_count:         u32,
    tool_counts:        HashMap<String, u32>,
    write_ratio:        f32,   // write+create+delete file actions / total file refs
    read_ratio:         f32,   // Read tool calls / total file-accessing tool calls
    bash_ratio:         f32,   // Bash invocations / total tool calls
    has_test_commands:  bool,
    has_build_commands: bool,
    has_doc_reads:      bool,
    has_doc_writes:     bool,
    has_test_file_refs: bool,
    has_errors:         bool,
    unique_file_count:  u32,
    total_lines_changed: i32,
}
```

Implements `Default` (all zeros/false/empty).

### `Session` (store row type)

```
Session {
    id:             String,            // UUIDv7
    source:         String,
    session_key:    String,
    started_at:     Option<DateTime<Utc>>,
    ended_at:       Option<DateTime<Utc>>,
    branch:         Option<String>,
    cwd:            Option<String>,
    event_count:    i64,
    turn_count:     i64,
    active_seconds: i64,
    compact_count:  i64,
    tool_stats:     ToolStats,
    created_at:     DateTime<Utc>,
    updated_at:     DateTime<Utc>,
}
```

### `Turn` (store row type)

```
Turn {
    id:           String,            // UUIDv7
    session_id:   String,
    ordinal:      i64,               // 1-based within a session
    started_at:   DateTime<Utc>,
    ended_at:     Option<DateTime<Utc>>,
    duration_ms:  Option<i64>,
    event_count:  i64,
    tool_stats:   ToolStats,
    intent_label: Option<String>,
    created_at:   DateTime<Utc>,
}
```

### `Classification` (store row type)

```
Classification {
    id:                    String,          // UUIDv7
    turn_id:               String,
    category_id:           String,          // underscore slug
    confidence:            f64,             // [0.0, 1.0]
    method:                String,          // "heuristic" | "ml"
    runner_up_category_id: Option<String>,
    runner_up_confidence:  Option<f64>,
    evidence:              Vec<String>,
    created_at:            DateTime<Utc>,
}
```

### `FileReferenceRow` (internal batch-insert type)

```
FileReferenceRow {
    turn_id:        String,
    session_id:     String,
    event_id:       String,
    path_hash:      String,          // hex-encoded hash, 16 chars
    path_cleartext: Option<String>,
    tool_name:      String,
    action:         String,          // "read" | "write" | "create" | "delete" | "execute"
    lines_changed:  Option<i32>,
}
```

### `StoreStats`

```
StoreStats {
    total_events:       i64,
    total_sessions:     i64,
    total_turns:        i64,
    classified_turns:   i64,
    unclassified_turns: i64,
}
```

### `StatsOverview`

```
StatsOverview {
    period_days:          i64,
    session_count:        i64,
    turn_count:           i64,
    classified_count:     i64,
    unclassified_count:   i64,
    total_active_seconds: i64,
    unique_file_count:    i64,
}
```

### `CategoryStat`

```
CategoryStat {
    id:    String,   // category slug
    label: String,   // human-readable label from classification_categories table
    count: i64,
    pct:   f64,      // percentage of total, rounded to one decimal place
}
```

---

## Public Functions

### `turn_detector` module

```
// Update a ToolStats in-place for a single PostToolUse event.
// File reference stats (unique_file_count, total_lines_changed, has_doc_*, has_test_file_refs)
// are maintained by the caller (TurnAccumulator), not by this function.
pub fn update_tool_stats(stats: &mut ToolStats, payload: &PostToolUsePayload)

// Returns true if the bash command looks like a test runner invocation.
// Matches: "cargo test", "cargo nextest", "npm test", "npm run test",
//          "npx jest", "npx vitest", "npx mocha", "pytest", "py.test",
//          "go test", "rspec", "jest", "vitest", "mocha", "bun test",
//          "make test", "make check"
pub fn is_test_command(cmd: &str) -> bool

// Returns true if the bash command looks like a build/compile step.
// Matches: "cargo build", "cargo check", "cargo clippy", "npm run build",
//          "npm run compile", "go build", "go vet", "tsc", "webpack",
//          "vite build", "make" (standalone or "make <target>"), "cmake",
//          "gradle build", "mvn compile", "mvn package"
pub fn is_build_command(cmd: &str) -> bool

// Returns true if the path looks like a documentation file.
// Extensions: .md, .txt, .rst, .adoc
// Basenames: readme*, changelog*, license*, contributing*, authors*, notice*
pub fn is_doc_file(path: &str) -> bool

// Returns true if the path looks like a test file.
// Directories: test, tests, spec, __tests__, fixtures
// Suffixes: _test.rs, _spec.ts, _spec.js, .test.ts, .test.js, .spec.ts,
//           .spec.js, test.java, tests.py, _test.go, test.rb, _spec.rb
// Prefixes: test_
pub fn is_test_file(path: &str) -> bool
```

---

## Traits / Interfaces

### `TurnUpdate` (enum)

Returned by `TurnAccumulator::process_event`. Not all events produce a
notification; the method returns `Option<TurnUpdate>`.

```
TurnUpdate::SessionStarted { session_id: String }
TurnUpdate::TurnStarted    { session_id: String, turn_id: String, ordinal: i32 }
TurnUpdate::TurnUpdated    { turn_id: String }
TurnUpdate::TurnClosed     { turn_id: String }
TurnUpdate::SessionEnded   { session_id: String }
```

### `TurnAccumulator` public API

```
// Construct with an open Store.
pub fn new(store: Store) -> Self

// Return a reference to the underlying Store for direct queries.
pub fn store(&self) -> &Store

// Process a single event. Returns a TurnUpdate when a notable state
// transition occurs, or None for internal-only updates (e.g., PreCompact).
pub async fn process_event(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>>
```

### `Store` public API

```
// Construction
pub async fn new(db_path: &Path) -> Result<Self>
pub async fn new_in_memory() -> Result<Self>          // tests only

// Raw pool access (for advanced callers such as the UI)
pub fn pool(&self) -> &SqlitePool

// Events
pub async fn insert_event(&self, event: &CoreEvent) -> Result<String>
    // Returns UUID of the inserted row. Idempotent: ON CONFLICT DO NOTHING.

// Sessions
pub async fn upsert_session(
    &self,
    session_key:    &str,
    source:         &str,
    started_at:     Option<DateTime<Utc>>,
    ended_at:       Option<DateTime<Utc>>,
    branch:         Option<&str>,
    cwd:            Option<&str>,
    event_count:    i64,
    turn_count:     i64,
    active_seconds: i64,
    compact_count:  i64,
    tool_stats:     &ToolStats,
) -> Result<String>
    // Returns canonical UUID (existing or newly inserted).

pub async fn get_session(&self, id: &str) -> Result<Option<Session>>
pub async fn list_sessions(&self, limit: i64, offset: i64) -> Result<Vec<Session>>
    // Ordered by started_at DESC.
pub async fn count_sessions(&self) -> Result<i64>

// Turns
pub async fn upsert_turn(
    &self,
    session_id:   &str,
    ordinal:      i64,
    started_at:   DateTime<Utc>,
    ended_at:     Option<DateTime<Utc>>,
    duration_ms:  Option<i64>,
    event_count:  i64,
    tool_stats:   &ToolStats,
    intent_label: Option<&str>,
) -> Result<String>
    // Unique constraint on (session_id, ordinal). Returns canonical UUID.

pub async fn get_turn(&self, id: &str) -> Result<Option<Turn>>
pub async fn get_turns_for_session(&self, session_id: &str) -> Result<Vec<Turn>>
    // Ordered by ordinal ASC.
pub async fn list_turns(
    &self,
    limit:      i64,
    offset:     i64,
    session_id: Option<&str>,
    category:   Option<&str>,
) -> Result<Vec<Turn>>
    // Ordered by started_at DESC. Filters are ANDed when both are Some.

// Classifications
pub async fn upsert_classification(
    &self,
    turn_id:               &str,
    category_id:           &str,
    confidence:            f64,
    method:                &str,
    runner_up_category_id: Option<&str>,
    runner_up_confidence:  Option<f64>,
    evidence:              &[String],
) -> Result<()>
    // Unique constraint on (turn_id, method). Overwrites on conflict.

pub async fn get_classification_for_turn(&self, turn_id: &str) -> Result<Option<Classification>>
    // Returns the most recently created classification for the turn.

pub async fn classification_counts_for_session(
    &self,
    session_id: &str,
) -> Result<HashMap<String, i64>>
    // Returns category_id -> count for all classified turns in a session.

// File references
pub async fn insert_file_references(&self, refs: &[FileReferenceRow]) -> Result<()>
    // Batch insert; INSERT OR IGNORE (idempotent).

pub async fn get_file_references_for_turn(
    &self,
    turn_id: &str,
) -> Result<Vec<FileReferenceRow>>
    // Ordered by rowid ASC (insertion order).

// Raw prompts
pub async fn insert_raw_prompt(
    &self,
    turn_id:     &str,
    session_id:  &str,
    text:        &str,
    captured_at: DateTime<Utc>,
) -> Result<()>

// Agent state (key-value)
pub async fn get_state(&self, key: &str) -> Result<Option<String>>
pub async fn set_state(&self, key: &str, value: &str) -> Result<()>
    // Known keys: "paused" ("true" | "false")

// Stats
pub async fn stats(&self) -> Result<StoreStats>
pub async fn stats_overview(&self, period_days: i64) -> Result<StatsOverview>
pub async fn stats_categories(&self, period_days: i64) -> Result<Vec<CategoryStat>>
    // Ordered by count DESC.
```

### `CoreAgent` public API

```
// Initialize with a data directory. Creates the directory if needed,
// opens the SQLite store, loads the privacy guard from cwd.
pub async fn new(data_dir: PathBuf) -> Result<Self>

// Initialize with an explicit project directory for .quarterdeck/ignore.
// Falls back to cwd when project_dir is None.
pub async fn with_project_dir(
    data_dir:    PathBuf,
    project_dir: Option<PathBuf>,
) -> Result<Self>

// Submit an event through the full pipeline:
//   1. Drop if paused.
//   2. Apply privacy guard to file references.
//   3. Process through TurnAccumulator (event storage, session/turn upserts,
//      ToolStats computation, file reference storage, raw prompt storage).
//   4. After TurnUpdated or TurnClosed: fetch ToolStats, run classifier.
//   5. Persist ClassificationResult via store.upsert_classification.
pub async fn submit_event(&self, event: CoreEvent) -> Result<()>

// Pause capture. Submitted events are silently dropped while paused.
pub async fn pause(&self) -> Result<()>

// Resume capture.
pub async fn resume(&self) -> Result<()>

// Returns true if the agent is currently paused.
pub async fn is_paused(&self) -> Result<bool>

// Returns a reference to the Arc<Mutex<TurnAccumulator>> for direct store queries.
// Callers must lock the mutex themselves; hold the guard only briefly.
pub fn store(&self) -> &Arc<Mutex<TurnAccumulator>>

// Returns a reference to the data directory.
pub fn data_dir(&self) -> &Path
```

---

## Expected Consumers

- **Adapters** (`agent/adapters/claude-code/`) — produce `CoreEvent` values via
  a `normalize()` function and call `CoreAgent::submit_event`.
- **CLI** (`agent/cli/`) — calls `CoreAgent::new` / `with_project_dir`, reads
  store data via `CoreAgent::store()`, calls `pause`/`resume`/`is_paused`.
- **UI** (`agent/ui/`) — reads `Session`, `Turn`, `Classification`,
  `StatsOverview`, `CategoryStat` via `Store` queries (read-only).
- **Phase 2 delivery loop** — will serialize `CoreEvent` (or a derived payload)
  for `POST /api/v1/events` to the server. The `idempotency_key` field on
  `CoreEvent` is the Phase 2 deduplication key.
