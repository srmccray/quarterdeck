# Definition of Done

What "done" means for each type of work in Quarterdeck.

## New API Endpoint

1. OpenAPI spec written and reviewed
2. Cucumber feature file with happy path + error scenarios
3. Handler implementation (thin -- delegates to domain module)
4. Domain logic with unit tests
5. All existing tests pass
6. `cargo clippy -- -D warnings` clean

## New Domain Module

1. Module README: what it does, what it depends on, what depends on it
2. Public API defined via trait or module-level functions
3. Domain types in the module (not in a shared grab-bag)
4. Unit tests for core logic
5. BDD feature file for integration scenarios
6. Database migrations owned by the module

## Bug Fix

1. Failing test that reproduces the bug
2. Fix applied
3. Test passes
4. No regressions in existing test suite

## Schema Change (DB, Protobuf, OpenAPI)

1. Migration script (forward and rollback)
2. Spec before code: schema written, then implementation updated
3. Downstream consumers updated
4. BDD scenarios updated if behavior changes

## Dashboard Feature

1. Component with TypeScript types (no `any`)
2. Unit test for non-trivial logic
3. Accessible (keyboard navigation, ARIA labels)
4. Responsive to common breakpoints
5. Privacy-respecting: no data shown without appropriate consent

## Compliance Artifact

1. Threat model, controls doc, or data classification written
2. Mapped to relevant SOC2 trust service criteria
3. Reviewed for completeness against the plan
