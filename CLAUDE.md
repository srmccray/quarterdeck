# Quarterdeck

Engineering intelligence for AI-assisted development teams. Self-hosted first, knowledge graph at the core.

## Operating Mode: Orchestrator

**The primary Claude Code session operates as an orchestrator only.** Do not directly implement tasks -- dispatch work to specialized subagents.

### Orchestrator Responsibilities

1. **Task Dispatch**: Delegate implementation work to subagents via the Task tool
2. **Coordination**: Manage dependencies between tasks, review agent outputs
3. **Backlog Management**: Use `tk` commands to triage, prioritize, and track work
4. **Serialized Dispatching**: Dispatch one task at a time. Wait for completion, review, then dispatch next.

### When to Invoke Subagents

| Agent | Invoke When... |
|-------|----------------|
| Rust implementation | Building agent, server, or shared crate code |
| BDD/test | Writing Cucumber features or test harnesses |
| Dashboard | Building React/TypeScript frontend code |
| Schema/spec | Writing OpenAPI specs, protobuf definitions, DB migrations |
| Docs/compliance | Writing threat models, SOC2 controls, data classification |

---

## Quick Reference

```bash
# Build
cargo build                        # Rust workspace
cargo test                         # All Rust tests
cargo clippy -- -D warnings        # Lint Rust
rustfmt --check src/**/*.rs        # Format check

# Dashboard (once initialized)
npm run build                      # Build dashboard
npm test                           # Dashboard tests

# Task management
tk create "task description"       # Create a tack
tk list                            # List all tacks
tk start <id>                      # Start working on a tack
tk done <id>                       # Complete a tack
tk stats                           # Overview
```

## Project Structure

```
quarterdeck/
  agent/
    hooks/           # Claude Code hook integration
    buffer/          # Local encrypted SQLite buffer
    privacy/         # Local privacy transformations
    cli/             # quarterdeck status, pause, purge, export
    protocol/        # Versioned agent-server message schema
  server/
    ingest/          # Payload reception, validation, idempotency
    classification/  # Heuristic + LLM classifiers, confidence scoring
    graph/           # Graph builder, queries, materialized views
    intelligence/    # Manager insight aggregation, knowledge map
    identity/        # Auth, RBAC, consent tracking, audit log
    api/             # HTTP handlers (thin -- delegates to domain modules)
  dashboard/
    manager/         # Knowledge map, footprints, team views
    developer/       # Personal history, privacy controls
  shared/
    protocol/        # Protobuf definitions (agent <-> server contract)
    domain/          # Shared domain types (Session, Engineer, File, etc.)
```

## Architecture Principles

- **Screaming architecture**: Organized by domain, not framework. Axum/SQLx/React are implementation details inside domain boundaries.
- **Controlled vocabulary**: One name per concept everywhere. Session, classification, engineer -- never synonyms.
- **Findability**: File names describe contents, not patterns. `confidence_scorer.rs` not `strategy.rs`.
- **Authority control**: One authoritative source per concept. TimescaleDB is truth; graph is derived.
- **Spec before code**: OpenAPI spec before handlers. Graph schema before workers. Threat model before ingest.
- **BDD first**: Every API endpoint has a Cucumber feature file before implementation.
- **Privacy by design**: No code content transmitted. File paths hashed by default. Consent enforced at API layer.
- **Descriptive taxonomy**: Classifications describe what happened, never judge quality. No leaderboards.

## Key Patterns

- Each domain module owns its own DB queries, migrations, and types
- API layer is a thin adapter -- no business logic in handlers
- Classifications carry confidence scores (0.0-1.0) and method indicators
- Below 0.6 confidence = "unclassified" (gap over bad guess)
- Corrections stored append-only alongside immutable originals
- Knowledge graph is always rebuildable from TimescaleDB source data

## Skill Quick Reference

| I want to... | Use |
|---|---|
| Explore something unknown | /blossom or /fractal |
| Research + prioritize | /gather -> /distill -> /rank |
| Review code | /review |
| Run a session | /status -> ... -> /retro -> /handoff |

## Do Not Modify

- `shared/protocol/` -- protobuf definitions are the single authority for agent-server contract
- `quarterdeck-plan.md` -- product plan, not implementation artifact
