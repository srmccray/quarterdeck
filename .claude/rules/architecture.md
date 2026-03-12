---
paths:
  - "agent/**"
  - "server/**"
  - "shared/**"
  - "dashboard/**"
---

# Architecture Rules

## Screaming Architecture

The directory structure communicates what the system does, not how it's built. Domain modules are the top-level organizing principle.

## Layer Boundaries

- **API layer** (`server/api/`): Thin adapter. Routes requests to domain modules. Contains NO business logic.
- **Domain modules** (`server/ingest/`, `server/classification/`, etc.): Own their types, queries, migrations, and logic.
- **Shared** (`shared/`): Only types that cross crate boundaries. Not a dumping ground.

## Import Rules

- Domain modules MUST NOT import from each other directly. Cross-domain communication goes through shared types or explicit interfaces.
- API handlers import from domain modules, never the reverse.
- Agent code MUST NOT import server code. Shared protocol crate is the bridge.
- Dashboard components import from a typed API client, never raw fetch calls.

## Naming

- File names describe contents: `confidence_scorer.rs`, not `strategy.rs` or `processor.rs`
- One concept, one name, everywhere (controlled vocabulary):
  - "session" (never "run", "interaction", "event batch")
  - "classification" (never "category", "label", "tag")
  - "engineer" (never "user", "developer", "member" in domain code)
- Module names match the domain they serve, not the framework they use

## Database

- TimescaleDB is the single source of truth
- Knowledge graph is a derived view (adjacency tables), always rebuildable
- Each domain module owns its own migrations
- Column-level encryption for PII

## Privacy

- No code content ever transmitted by the agent
- File paths hashed by default; cleartext requires explicit opt-in
- Consent enforced at the API layer, not the UI
- Manager drill-down gated on engineer consent
- Product must degrade gracefully when engineers decline opt-in
