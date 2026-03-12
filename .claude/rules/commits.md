# Commit Conventions

This project uses conventional commits. The initial commit used a short descriptive message.

## Format

```
<type>(<scope>): <description>

[optional body]
```

## Types

- **feat**: New feature or capability
- **fix**: Bug fix
- **spec**: BDD feature file, OpenAPI spec, protobuf definition, or schema
- **refactor**: Code restructuring without behavior change
- **test**: Adding or updating tests (non-BDD)
- **docs**: Documentation, threat models, compliance artifacts
- **chore**: Build config, CI, tooling, dependencies
- **security**: Privacy controls, encryption, audit log changes

## Scopes

Use the domain module name: `agent`, `server`, `dashboard`, `shared`, `ingest`, `classification`, `graph`, `intelligence`, `identity`, `api`, `privacy`, `buffer`, `hooks`, `cli`, `protocol`.

## Examples

```
feat(ingest): add payload validation with idempotency keys
spec(classification): add cucumber feature for confidence scoring
fix(agent/buffer): handle SQLite WAL checkpoint on low disk
docs(security): add threat model for agent-server channel
```

## Rules

- Scope is required for all types except `chore` and `docs`
- Body is required for `security` type commits
- Reference tack IDs in the body when applicable: `Tack: tk-42`
