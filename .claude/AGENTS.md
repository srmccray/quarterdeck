# Agent Catalog

Quick reference for which agent to dispatch for each task type.

## Agents

| Agent | Purpose | Model | Invoke When |
|-------|---------|-------|-------------|
| rust-implementer | Build Rust code in agent/, server/, shared/ | sonnet | Implementing domain logic, API handlers, database queries |
| bdd-author | Write Cucumber features and step definitions | sonnet | BEFORE implementation -- BDD first |
| dashboard-developer | Build React/TypeScript frontend | sonnet | Manager views, developer views, privacy UI |
| schema-designer | Write OpenAPI, protobuf, DB migrations, graph schema | sonnet | BEFORE implementation -- spec before code |
| code-reviewer | Review changes against project rules | sonnet | Before merging, after implementation |
| debugger | Diagnose and fix bugs | sonnet | Bug reports, test failures, unexpected behavior |
| compliance-author | Write SOC2 artifacts, threat models, data classification | sonnet | Threat models, controls mapping, privacy assessments |
| graph-builder | Knowledge graph builder, queries, materialized views | sonnet | Graph schema, queries, knowledge map, footprints |
| privacy-implementer | Privacy transforms, consent, deletion, audit logging | sonnet | ANY change touching PII, consent, or engineer-controlled data |

## Capabilities Matrix

| Agent | Reads Code | Writes Code | Runs Tests | Uses Tacks |
|-------|-----------|-------------|-----------|-----------|
| rust-implementer | Y | Y | Y | Y |
| bdd-author | Y | Y | Y | Y |
| dashboard-developer | Y | Y | Y | Y |
| schema-designer | Y | Y | N | Y |
| code-reviewer | Y | N | Y | Y |
| debugger | Y | Y | Y | Y |
| compliance-author | Y | Y | N | Y |
| graph-builder | Y | Y | Y | Y |
| privacy-implementer | Y | Y | Y | Y |

## Ordering Rules

1. **schema-designer** and **bdd-author** run BEFORE **rust-implementer** (spec before code, BDD first)
2. **compliance-author** runs BEFORE implementation for threat models, AFTER for controls verification
3. **privacy-implementer** reviews ANY change that adds PII or modifies data flow
4. **code-reviewer** runs AFTER implementation, BEFORE merge

## Common Workflows

### New API Endpoint
1. `schema-designer` -- Write OpenAPI spec
2. `bdd-author` -- Write Cucumber feature (happy path + errors)
3. `rust-implementer` -- Implement thin handler + domain logic
4. `privacy-implementer` -- If endpoint touches PII or consent
5. `code-reviewer` -- Final review

### New Domain Module
1. `schema-designer` -- DB migrations and types
2. `bdd-author` -- Feature files for integration scenarios
3. `rust-implementer` -- Module implementation
4. `code-reviewer` -- Review

### Knowledge Graph Work
1. `schema-designer` -- Graph schema changes (if needed)
2. `graph-builder` -- Builder logic, queries, materialized views
3. `rust-implementer` -- Wiring into intelligence module (if needed)
4. `code-reviewer` -- Review

### Dashboard Feature
1. Check API endpoint exists (if not, run New API Endpoint workflow first)
2. `dashboard-developer` -- Build component
3. `code-reviewer` -- Review

### Bug Fix
1. `debugger` -- Diagnose, write failing test, fix
2. `code-reviewer` -- Review fix

### SOC2 Compliance Artifact
1. `compliance-author` -- Write threat model / controls doc / data classification
2. `code-reviewer` -- Review for accuracy against implementation

### Privacy Change
1. `privacy-implementer` -- Implement transforms, consent, deletion
2. `bdd-author` -- Feature file for consent behavior
3. `code-reviewer` -- Review with privacy focus

## Agent Dispatch Cheat Sheet

| Tack involves... | Primary agent | Also consider |
|-------------------|--------------|---------------|
| Cargo workspace, crate code | rust-implementer | schema-designer (if new types) |
| `.feature` files | bdd-author | -- |
| React components | dashboard-developer | -- |
| OpenAPI, protobuf, SQL migrations | schema-designer | -- |
| Threat model, controls, data classification | compliance-author | -- |
| Graph nodes, edges, queries, views | graph-builder | schema-designer (if schema changes) |
| Hashing, consent, deletion, audit log | privacy-implementer | compliance-author (for controls mapping) |
| Bug report | debugger | -- |
| Pre-merge review | code-reviewer | privacy-implementer (if PII involved) |
