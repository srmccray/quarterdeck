# Project Memory

## Architecture Quick Ref
- Screaming architecture: domain-first organization (agent/, server/, dashboard/, shared/)
- Rust workspace: agent + server + shared crates
- Dashboard: React/TypeScript, served by server
- Database: TimescaleDB (single stateful service)
- Knowledge graph: adjacency tables in Postgres, not a separate graph DB
- Agent-server protocol: versioned protobuf

## Domain Modules
- **agent/hooks**: Claude Code hook integration
- **agent/buffer**: Local encrypted SQLite buffer
- **agent/privacy**: Hashing, stripping, consent enforcement
- **server/ingest**: Payload reception, validation, idempotency
- **server/classification**: Heuristic + LLM classifiers, confidence scoring
- **server/graph**: Graph builder, queries, materialized views
- **server/intelligence**: Manager insight aggregation
- **server/identity**: Auth, RBAC, consent, audit log
- **server/api**: Thin HTTP adapter layer

## Phase 1 Graph Schema
- Nodes: Engineer, Session, File
- Edges: AUTHORED (Engineer -> Session), TOUCHED (Session -> File)

## Common Issues
- pnpm not installed; using npm for dashboard
- No source code yet; project is in bootstrap phase

## Agent Selection
- Rust implementation work -> Rust subagent
- Feature files / BDD specs -> BDD subagent
- React dashboard work -> Dashboard subagent
- Schema / migration / spec -> Schema subagent
- Threat model / SOC2 / compliance docs -> Docs subagent
