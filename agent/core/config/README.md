# Classifier Configuration

This directory contains the default configuration for Quarterdeck's heuristic
turn classifier.

## How Classification Works

Each turn (one human prompt plus all AI tool responses) is classified into one
of the following categories:

| Category | Description |
|---|---|
| `context_loading` | Reading files, browsing directories, gathering context |
| `generation` | Writing new code or files from scratch |
| `iteration` | Refining existing code with Edit/MultiEdit tools |
| `debugging` | Diagnosing failures: test runs, errors, bash-heavy |
| `testing` | Writing and running tests, test file references present |
| `exploration` | Open-ended investigation: bash-heavy, no writes, no errors |
| `documentation` | Writing or editing documentation files (*.md, etc.) |
| `code_review` | Reading and analysing existing code without modifying it |
| `planning` | Task/issue management via CLI tools (tk, gh, etc.) |
| `discussion` | Zero tool calls — purely conversational turn |
| `unclassified` | Confidence below threshold (0.60 default) |

The classifier never judges quality. All categories describe what happened,
not how well.

### Scoring

Classification runs in four steps:

1. **Signal extraction.** Tool events in the turn are aggregated into a
   `ToolStats` snapshot: ratios, counts, boolean flags.

2. **Per-category scoring.** Every category has a list of `ScoringRule`
   entries in the config.  Each rule has a `condition` and a `weight`.  The
   raw score for a category is the sum of weights for all rules whose condition
   is true, clamped to `[0.0, 1.0]`.

3. **Confidence computation.** The winning score and runner-up score are
   combined with a scale factor derived from the total tool call count:

   ```
   gap              = winner_score - runner_up_score
   signal_strength  = winner_score * 0.8 + gap * 0.2
   confidence       = scale_factor(event_count) * signal_strength
   ```

   The scale factor starts at 0.4 for a single tool call and reaches 1.0 for
   13+ tool calls.  Short turns require stronger signals to earn high
   confidence.

4. **Threshold check.** If `confidence < global.confidence_threshold` (default
   0.60), the turn is reported as `unclassified`.  The actual winner is
   preserved as the runner-up so the signal is not lost.

### Discussion Fast-Path

When `total_tool_calls == 0`, the normal scoring pipeline is bypassed.  The
turn is classified as `discussion` with a fixed confidence of
`global.discussion_confidence` (default 0.70).

### Documentation Scale Floor

Short documentation turns (e.g. two Write calls and one Read) are
definitively doc-writing turns even though their low tool count would normally
produce low confidence.  When the winner is `documentation`, `has_doc_writes`
is true, and the raw score is ≥ `global.doc_scale_floor_score_threshold`
(default 0.45), the event count is floored at
`global.doc_scale_floor_min_events` (default 5) before the scale factor
lookup.

## Config File Format

The config is a TOML file with two top-level sections: `[global]` and
`[categories]`.

### `[global]`

```toml
[global]
confidence_threshold = 0.60          # below this → "unclassified"
signal_strength_winner_weight = 0.8  # weight of winner score in formula
signal_strength_gap_weight    = 0.2  # weight of gap in formula
discussion_confidence         = 0.7  # fixed confidence for zero-tool turns
doc_scale_floor_score_threshold = 0.45
doc_scale_floor_min_events      = 5
```

### `[[global.scale_factors]]`

An ordered list of event-count ranges to scale factors:

```toml
[[global.scale_factors]]
min_events = 1
max_events = 1   # omit for open-ended
factor     = 0.4
```

Ranges are checked in order; the first match wins.  The final entry should
have no `max_events` to cover all larger counts.

### `[[categories.<name>.rules]]`

Each category has a list of scoring rules:

```toml
[[categories.generation.rules]]
weight      = 0.40
description = "High write ratio: majority of file actions were writes"

[categories.generation.rules.condition]
type  = "threshold"
field = "write_ratio"
op    = "gt"
value = 0.6
```

Positive `weight` = bonus; negative `weight` = penalty.

### Condition Types

| Type | Fields | Description |
|---|---|---|
| `threshold` | `field`, `op`, `value` | Compare a numeric ToolStats field |
| `bool_field` | `field`, `expected` | Check a boolean ToolStats field |
| `tool_present` | `tool` | Tool appears at least once |
| `tool_count_threshold` | `tool`, `op`, `value` | Tool count comparison |
| `compound_all` | `all: [...]` | All sub-conditions true (AND) |
| `compound_any` | `any: [...]` | Any sub-condition true (OR) |
| `compound_none` | `none: [...]` | No sub-condition true (NOT ANY) |
| `doc_write_ratio_tier` | `weight_all`, `weight_majority`, `weight_minority` | Tiered doc write bonus |
| `search_ratio_threshold` | `op`, `value` | (Grep+Glob)/total_calls comparison |
| `tool_pair_count_threshold` | `tool_a`, `tool_b`, `op`, `value` | Sum of two tool counts |

Comparison operators (`op`): `gt`, `gte`, `lt`, `lte`, `eq`.

**Numeric fields** available in `threshold`:
`write_ratio`, `read_ratio`, `bash_ratio`, `total_tool_calls`,
`unique_file_count`, `total_lines_changed`, `doc_write_ratio`,
`write_count`, `read_count`, `bash_count`.

**Boolean fields** available in `bool_field`:
`has_test_commands`, `has_build_commands`, `has_doc_reads`, `has_doc_writes`,
`has_test_file_refs`, `has_task_management_commands`, `has_errors`.

## How to Override

Pass a custom config file at startup via the CLI flag or environment variable:

```bash
# CLI flag
quarterdeck --classifier-config /path/to/my_classifier.toml

# Environment variable
QUARTERDECK_CLASSIFIER_CONFIG=/path/to/my_classifier.toml quarterdeck
```

If the file is missing or invalid TOML, Quarterdeck reports an error and exits.
There is no silent fallback to defaults.

The override file must be a complete valid `ClassifierConfig` in TOML format.
Start by copying `classifier_defaults.toml` and editing the values you want
to change.

## Example: Changing a Weight

**Scenario:** You want generation to win less aggressively for high-write
turns because your team frequently writes documentation using Write tool calls
to `.md` files and the classifier is mis-labelling those as generation.

The relevant rule in the default config is:

```toml
[[categories.generation.rules]]
weight = 0.4
description = "High write ratio: majority of file actions were writes"

[categories.generation.rules.condition]
type  = "threshold"
field = "write_ratio"
op    = "gt"
value = 0.6
```

In your override file, lower the weight for that rule:

```toml
[[categories.generation.rules]]
weight = 0.15   # was 0.40 — reduced to let doc signals win
description = "High write ratio: majority of file actions were writes"

[categories.generation.rules.condition]
type  = "threshold"
field = "write_ratio"
op    = "gt"
value = 0.6
```

Run `cargo test` after modifying the default config to verify the golden
regression test (`test_golden_default_config_regression`) still passes.

## Runtime vs. Embedded Default

The default config is embedded in the binary via `include_str!` in
`classifier_config.rs`.  The `ClassifierConfig::default()` implementation
encodes the same values as Rust structs.  Both representations are tested to
be identical (see `test_default_config_round_trips_through_toml` and
`test_defaults_toml_file_deserializes`).

At runtime, if no override path is provided, `ClassifierConfig::default()` is
used directly — no file I/O occurs.  The TOML file is present for reference,
operator customisation, and as the authoritative format documentation.
