# Classification Contracts

Covers: `agent/core/src/classifier.rs`

---

## Types Produced

### `ClassificationResult`

Returned by `classify`. Not serialized to the store directly — the caller
(`CoreAgent`) decomposes it and calls `Store::upsert_classification`.

```
ClassificationResult {
    category:            String,         // underscore slug; "unclassified" when confidence < 0.6
    confidence:          f32,            // [0.0, 1.0]
    method:              String,         // always "heuristic" for this classifier
    evidence:            String,         // human-readable explanation of signals that fired
    runner_up_category:  Option<String>, // second-ranked category (or actual winner when unclassified)
    runner_up_confidence: Option<f32>,
}
```

---

## Constants

```
CONFIDENCE_THRESHOLD: f32 = 0.6
    // Results with confidence < 0.6 are assigned category "unclassified".
    // The actual winner is preserved in runner_up_category so the signal is not lost.
```

---

## Taxonomy (8 scoreable categories + 1 sentinel)

| Slug | Meaning |
|------|---------|
| `context_loading` | Reading files, docs, and structure to understand the codebase |
| `generation` | Producing new code or files with high write ratio |
| `iteration` | Refining existing code via Edit/MultiEdit with mixed read/write |
| `debugging` | Running tests or bash to diagnose failures; low write ratio |
| `testing` | Writing or running tests with test file references |
| `exploration` | Bash + read tools to investigate a codebase without writing |
| `documentation` | Writing documentation files (.md, .txt, README*, etc.) |
| `code_review` | Read-heavy, many files, no writes, Grep-assisted |
| `unclassified` | Sentinel: confidence < 0.6; actual winner stored as runner_up |

---

## Public Functions

```
// Run the heuristic classifier against a set of tool statistics.
// Scores all 8 categories, selects the winner, computes confidence,
// and returns a ClassificationResult.
pub fn classify(stats: &ToolStats) -> ClassificationResult
```

---

## Internal Scoring Functions

All return a raw score in `[0.0, 1.0]`. Not part of the public API — documented
here for auditing and server-side reimplementation.

```
fn score_context_loading(stats: &ToolStats) -> f32
    // +0.35  write_ratio < 0.1
    // +0.30  read_ratio > 0.7
    // +0.20  has_doc_reads
    // +0.10  total_tool_calls > 3
    // +0.10  unique_file_count > 4
    // +0.10  tool_counts contains "LS"
    // +0.10  tool_counts contains "Glob"
    // +0.10  tool_counts contains "Grep"
    // -0.30  write_ratio > 0.5
    // -0.20  has_build_commands
    // -0.10  has_test_commands

fn score_generation(stats: &ToolStats) -> f32
    // +0.40  write_ratio > 0.6
    // +0.20  total_lines_changed > 50
    // +0.20  tool_counts contains "Write"
    // +0.15  bash_ratio < 0.1
    // +0.10  total_tool_calls > 2
    // +0.10  has_test_file_refs
    // -0.20  read_ratio > 0.8
    // -0.15  has_test_commands
    // -0.15  has_errors
    // -0.10  has_build_commands

fn score_iteration(stats: &ToolStats) -> f32
    // +0.30  (Edit count + MultiEdit count) > 0
    // +0.25  has_test_commands
    // +0.20  0.2 < write_ratio < 0.7
    // +0.15  has_build_commands
    // +0.10  total_tool_calls > 4
    // -0.20  write_ratio < 0.1
    // -0.15  total_tool_calls < 2

fn score_debugging(stats: &ToolStats) -> f32
    // +0.30  has_test_commands
    // +0.25  bash_ratio > 0.3
    // +0.25  Bash count > 2 AND write_ratio < 0.2  (strong combined signal)
    // +0.20  has_errors
    // +0.15  read_ratio > 0.5
    // +0.10  write_ratio < 0.3
    // -0.30  write_ratio > 0.6

fn score_testing(stats: &ToolStats) -> f32
    // +0.35  has_test_commands
    // +0.30  has_test_file_refs
    // +0.15  bash_ratio > 0.3
    // +0.10  has_build_commands
    // -0.15  write_ratio < 0.1

fn score_exploration(stats: &ToolStats) -> f32
    // +0.25  bash_ratio > 0.2
    // +0.20  read_ratio > 0.4
    // +0.20  write_ratio < 0.2
    // +0.15  unique_file_count > 5
    // +0.15  tool_counts contains "Grep"
    // +0.10  tool_counts contains "Glob"
    // +0.10  total_tool_calls < 8
    // -0.20  write_ratio > 0.4
    // -0.10  has_doc_reads

fn score_documentation(stats: &ToolStats) -> f32
    // +0.50  has_doc_writes
    // +0.20  has_doc_reads
    // +0.15  write_ratio > 0.4
    // +0.10  bash_ratio < 0.1
    // -0.20  has_test_commands
    // -0.20  has_build_commands

fn score_code_review(stats: &ToolStats) -> f32
    // +0.30  write_ratio < 0.1
    // +0.25  read_ratio > 0.7
    // +0.20  tool_counts contains "Grep"
    // +0.10  total_tool_calls > 5
    // +0.10  unique_file_count > 3
    // +0.10  bash_ratio < 0.1
    // -0.25  write_ratio > 0.3
    // -0.15  has_test_commands
```

---

## Confidence Formula

```
fn scale_factor(event_count: u32) -> f32
    // 0 events  → 0.0
    // 1 event   → 0.4
    // 2 events  → 0.55
    // 3 events  → 0.65
    // 4 events  → 0.75
    // 5-7       → 0.85
    // 8-12      → 0.92
    // 13+       → 1.0

fn compute_confidence(winner_score: f32, runner_up_score: f32, event_count: u32) -> f32
    // scale        = scale_factor(event_count)
    // gap          = winner_score - runner_up_score
    // signal_str   = clamp(winner_score * 0.6 + gap * 0.4, 0.0, 1.0)
    // confidence   = clamp(scale * signal_str, 0.0, 1.0)
```

`event_count` passed to `compute_confidence` is `stats.total_tool_calls` (not
a separate event count).

---

## Evidence Generation

```
fn generate_evidence(stats: &ToolStats, winning_category: &str, confidence: f32) -> String
    // Returns a non-empty human-readable string. Always populated even for
    // unclassified results. The output is stored as a single element in the
    // evidence: Vec<String> on Classification.
```

---

## Expected Consumers

- **`CoreAgent`** (`agent/core/src/agent.rs`) — calls `classify(&turn.tool_stats)`
  after every `TurnUpdated` or `TurnClosed` notification; persists the result
  via `Store::upsert_classification`.
- **CLI `classify` command** (`agent/cli/`) — calls `classify` to reclassify
  stored turns on demand.
- **Phase 2 server** (`server/classification/`) — will accept a
  `ClassificationResult`-shaped payload in the delivery envelope. The server
  validates/overrides with ML models; the `method` field distinguishes
  `"heuristic"` (agent-produced) from `"ml"` (server-produced).
