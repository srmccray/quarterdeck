# Quarterdeck

Engineering intelligence for AI-assisted development teams. Quarterdeck observes how engineers use AI coding tools, classifies the work being done, and surfaces patterns — without judging quality.

**Self-hosted first.** Your data stays on your machine. No cloud dependency, no telemetry.

**Tool-agnostic by design.** Claude Code is the first supported adapter. The core compiles without any adapter code.

## What It Does

Quarterdeck hooks into your AI coding tool and captures every interaction as structured data:

- **Turns** — one human prompt plus all AI tool responses (reads, writes, bash commands)
- **Classifications** — each turn is automatically labeled: `generation`, `debugging`, `iteration`, `context_loading`, `testing`, `exploration`, `documentation`, `code_review`, `planning`, or `discussion`
- **Accuracy tracking** — compare heuristic labels against human/AI ground truth across classifier versions

```
You (prompt) → AI (tool calls) → Quarterdeck (capture → classify → store)
```

## Quick Start

### Install

```bash
git clone https://github.com/srmccray/quarterdeck.git
cd quarterdeck
make install    # builds release binary → ~/.local/bin/quarterdeck
```

### Initialize

```bash
quarterdeck init
```

This detects your AI tools, installs hooks (Claude Code supported), and creates the local SQLite store.

### Verify

```bash
# Use your AI tool normally, then check:
quarterdeck status
```

```
Quarterdeck Status
==================
State:          active
Data dir:       /Users/you/Library/Application Support/quarterdeck
DB size:        5.6 MB

Events:         4001
Sessions:       21
Turns:          165
  Classified:   165 (100%)
  Unclassified: 0 (0%)
```

## Commands

| Command | Description |
|---------|-------------|
| `quarterdeck init` | Detect AI tools, install hooks, create store |
| `quarterdeck status` | Store health and session summary |
| `quarterdeck inspect` | View turns with classifications and tool stats |
| `quarterdeck classify` | Re-run the heuristic classifier against stored turns |
| `quarterdeck accuracy` | Compare classifier versions against ground truth |
| `quarterdeck export-labels` | Export classification data as JSON or CSV |
| `quarterdeck ui` | Launch the local web UI on localhost:9400 |
| `quarterdeck pause` / `resume` | Toggle event capture |

### Inspect Turns

```bash
quarterdeck inspect --limit 5
```

```
Turn #  8  [session 019d0da3]  2026-03-21 00:15  duration: 3m 42s
  Classification: iteration (confidence: 0.87, method: heuristic)
  Tool calls: 14  (Edit×5, Read×4, Bash×3, Grep×2)
  Files: 8 unique  write_ratio: 0.36
```

### Track Accuracy Over Time

```bash
quarterdeck accuracy
```

```
Classifier Accuracy by Version

Active version: 0.0.1

VERSION         TURNS  AGREE       RATE   AVG CONF
--------------------------------------------------
0.0.1              54     28      51.9%      66.4% *
```

Add `--version 0.0.1` to see the confusion matrix for a specific version.

### Export for Analysis

```bash
quarterdeck export-labels --format csv > labels.csv
quarterdeck export-labels --format json > labels.json
```

Exports heuristic, human, and AI labels side-by-side with agreement flags and tool stats — ready for pandas, notebooks, or ML training pipelines.

## Web UI

```bash
quarterdeck ui --open
```

Browse sessions and turns, review classifications, add human labels for ground truth, and view confidence distributions — all from localhost:9400.

## Classification

Quarterdeck classifies every turn using a configurable heuristic scoring engine. The classifier examines tool call patterns (write ratios, bash commands, file types, test runners) to determine what the engineer was doing.

| Category | The engineer was... |
|----------|---------------------|
| `context_loading` | Reading files and structure to build understanding |
| `generation` | Writing new code or files from scratch |
| `iteration` | Refining existing code based on feedback |
| `debugging` | Diagnosing errors, reading stack traces |
| `exploration` | Researching how something works |
| `documentation` | Writing or editing docs, READMEs |
| `testing` | Writing or running tests |
| `code_review` | Reading diffs, evaluating changes |
| `planning` | Managing tasks, triaging issues |
| `discussion` | Pure conversation, no tool use |

Classifications describe what happened — never judge quality. Below 0.60 confidence = `unclassified`. A gap in data is better than a bad guess.

### Versioned Classifier

The classifier config carries a version label (e.g., `0.0.1`). Every classification row records which version produced it, enabling accuracy tracking over time:

1. Tune rules in `agent/core/config/classifier_defaults.toml`
2. Bump the `version` field
3. Rebuild and install
4. New turns get classified with the new version
5. `quarterdeck accuracy` shows how each version performs against ground truth

See [Classifier Configuration](agent/core/config/README.md) for the full scoring model, condition types, and override instructions.

## Project Structure

```
quarterdeck/
  agent/
    core/             # Local store, classifier, turn detection (tool-agnostic)
    adapters/
      claude-code/    # Claude Code hook adapter
    cli/              # CLI: init, status, inspect, classify, accuracy, ui, pause
    ui/               # Embedded local web UI (SPA served from the binary)
```

## Architecture

- **Turn-first data model.** A turn (human message + AI tool responses) is the atomic unit. Sessions are containers. Classification happens at the turn level.
- **Heuristic classification in the agent.** Turns are classified locally the moment they're captured. No server needed.
- **Tool-agnostic core.** The core compiles without adapter code. Claude Code is the first adapter, not a structural assumption.
- **Pipeline-ready.** Export labels in JSON/CSV for external ML training or analysis. The heuristic classifier is the starting point — not the ceiling.

## Development

```bash
cargo build                        # Build workspace
cargo test                         # Run all tests
cargo clippy -- -D warnings        # Lint
make install                       # Build release + install to ~/.local/bin
```

## Current Phase

**Phase 1.5: Dogfooding Validation** — Gathering real usage data, tuning the heuristic classifier, building accuracy tracking infrastructure. The classifier is actively being improved through human and AI labeling of captured turns.

## License

Proprietary. All rights reserved.
