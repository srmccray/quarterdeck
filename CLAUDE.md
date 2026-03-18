# Quarterdeck

Engineering intelligence for AI-assisted development teams. Self-hosted first, knowledge graph at the core, tool-agnostic by design.

## Operating Mode: Orchestrator

**The primary Claude Code session operates as an orchestrator only.** Do not directly implement tasks -- dispatch work to specialized subagents.

### Orchestrator Responsibilities

1. **Task Dispatch**: Delegate implementation work to subagents via the Agent tool
2. **Coordination**: Manage dependencies between tasks, review agent outputs
3. **Backlog Management**: Use `tk` commands to triage, prioritize, and track work

### When to Invoke Subagents

| Agent | Invoke When... |
|-------|----------------|
| rust-implementer | Building agent core, server, or adapter code |
| bdd-author | Writing Cucumber features or BDD specs (BEFORE implementation) |
| dashboard-developer | Building React/TypeScript frontend (auth UI, manager views, developer views) |
| schema-designer | Writing OpenAPI specs, DB migrations, graph schema |
| code-reviewer | Pre-merge review against project rules |
| debugger | Bug reports, test failures |
| compliance-author | Threat models, SOC2 controls, data classification (Phase 5+) |
| graph-builder | Knowledge graph schema, queries, materialized views (Phase 4+) |
| privacy-implementer | Any change touching PII, consent, or engineer-controlled data |

---

## Quick Reference

```bash
# Build
cargo build                        # Rust workspace
cargo test                         # All Rust tests
cargo clippy -- -D warnings        # Lint Rust

# Agent
cargo build -p agent               # Build agent binary
quarterdeck status                 # Check agent status
quarterdeck inspect                # View captured turns and classifications
quarterdeck classify               # Re-run classifier against stored data
quarterdeck ui                     # Launch local web UI on localhost:9400

# Dashboard (when initialized)
cd dashboard && npm run build      # Build React dashboard
cd dashboard && npm run lint       # Lint TypeScript

# Task management
tk epic                            # Show epic progress
tk list                            # List all tacks
tk ready                           # Show ready-to-work tasks
```

## Project Structure

```
quarterdeck/
  agent/
    core/             # Local store, classifier, delivery — tool-agnostic
    adapters/
      claude-code/    # Claude Code hook adapter (first adapter)
    cli/              # init, status, inspect, classify, ui, pause, login
    ui/               # Embedded local web UI assets
  server/
    ingest/           # Payload reception, validation, idempotency
    pipeline/         # Orchestration: ingest → turns → classify → graph → audit
    classification/   # Server-side classifier (Phase 2: copies agent label; Phase 5: validates/overrides)
    graph/            # Graph builder, queries, materialized views (Phase 4)
    intelligence/     # Manager insight aggregation
    identity/         # Auth (OIDC only), RBAC, consent, audit log (Phase 3)
    api/              # HTTP handlers (thin — delegates to domain modules)
  dashboard/
    auth/             # Login, consent, registration UI (Ory Kratos + Hydra flows)
    manager/          # Team activity, knowledge map, footprints
    developer/        # Personal history, privacy controls, data management
```

## Design Principles

### Domain-Driven Design

- **Bounded contexts.** Agent, server, and dashboard are separate bounded contexts with explicit contracts between them. The agent speaks `CoreEvent`; the server speaks its own domain types. No shared domain crate.
- **Ubiquitous language.** One name per concept everywhere. A "turn" is always a turn — never an "interaction," "exchange," or "round." A "classification" is always a classification — never a "category," "label," or "tag." The vocabulary is enforced through types and code review.
- **Aggregates.** Sessions are the aggregate root for turns. Turns are the base unit of classification. Events are raw immutable facts that produce turns.
- **Domain modules own their data.** Each module owns its own DB queries, migrations, and types. No cross-module table access. The API layer is a thin adapter — no business logic in handlers.
- **Value objects.** Classifications carry confidence scores (0.0-1.0) and method indicators (`heuristic`, `ml`). Intent labels are structured values derived from tool patterns. Both are immutable once produced.

### Spec-Driven Design

- **OpenAPI is the single source of truth** for all API boundaries. Spec before code — always.
- **TypeScript types generated from OpenAPI** via `openapi-typescript`. No hand-written cross-language types. No `any` in the data layer.
- **BDD as AI interface.** Cucumber feature files are machine-readable behavior specs written before implementation. They serve as structured requirements that agents parse before implementing handlers.
- **No protobuf.** System speaks JSON over HTTP. OpenAPI is the single contract authority.
- **Schema changes require migration scripts** — forward and rollback, numbered per module.

### Architecture Principles

- **Agent-first development.** The agent is where data quality is determined. Validate data capture before building server features.
- **Turn-first data model.** A turn (human message + AI tool responses) is the atomic unit. Sessions are containers. Classification happens at the turn level.
- **Tool-agnostic agent.** Core compiles without adapter code. Claude Code is the first adapter, not a structural assumption. The boundary test: delete the Claude Code adapter and the core still compiles.
- **Heuristic classification in the agent.** Turns are classified locally the moment they're captured. Server copies agent labels in Phase 2 (rubber stamp); validates/overrides with ML models in Phase 5.
- **Pipeline coordinator.** Ingest accepts payloads. `server/pipeline/` fans out to classification, graph, audit. Ingest is not an orchestrator.
- **Self-hosted first, cloud later.** dbt model: self-hosted proves PMF, cloud adds convenience. Same pipeline, different retention defaults.
- **Privacy through access control.** Self-hosted sends everything (including prompts). Privacy enforced server-side via RBAC and retention policies, not agent-side filtering. Raw prompts in separate `raw_payloads` table with independent retention.
- **Descriptive taxonomy.** Classifications describe what happened, never judge quality. No leaderboards, no rankings.
- **Below 0.6 confidence = "unclassified."** A gap in data is better than a bad guess.
- **Corrections stored append-only** alongside immutable originals.
- **Knowledge graph is always rebuildable** from source data.

## Key Data Model

```
Turn = {
  human_message,
  tool_responses: [ToolUse events],
  files_touched: [{ path, action, lines_changed }],
  tool_stats: { tool_counts, write_ratio, bash_ratio, ... },
  intent_label: structured intent (e.g., "debugging:auth-flow"),
  classification: { category, confidence, method }
}

Session = {
  turns: [Turn],
  classification: majority_vote(turn_classifications),
  metadata: { tool, branch, duration, turn_count }
}
```

## Phase Overview

| Phase | Focus | Key Deliverable |
|-------|-------|-----------------|
| 1 | Agent in isolation | Local capture, classify, inspect — no server |
| 1.5 | Dogfooding validation | Accuracy report, manager prototype, privacy audit |
| 2 | Server & delivery | Ingest pipeline, agent delivery loop, simple auth |
| 3 | Dashboard & auth | Manager MVP, Ory Hydra/Kratos, privacy controls |
| 4 | Knowledge graph | Expertise mapping, bus factor, knowledge map |
| 5 | Classification intelligence | ML classifier, active learning, feedback UI |
| 6 | Git integration | PR correlation, outcome metrics, reviewer suggestions |

**Current phase: 1 — Agent in Isolation**

## Skill Quick Reference

| I want to... | Use |
|---|---|
| Explore something unknown | /blossom or /fractal |
| Research + prioritize | /gather -> /distill -> /rank |
| Review code | /review |
| Run a session | /status -> ... -> /retro -> /handoff |

## Do Not Modify

- `.claude_docs/quarterdeck-plan-v3.md` — authoritative product plan
- `.claude_docs/quarterdeck-plan-v2.md` — v2 reference (lessons learned)
- `.claude_docs/quarterdeck-plan-v1.md` — v1 reference (lessons learned)
