---
paths:
  - "**/*.rs"
  - "**/*.feature"
---

# Testing

## BDD First

Every API endpoint and integration boundary gets a Cucumber feature file BEFORE implementation. Feature files are living documentation, regression harness, and SOC2 processing integrity evidence.

## Test Location

- **Unit tests**: Inline `#[cfg(test)] mod tests` in the same file as the code
- **Integration tests**: `tests/` directory at the crate root
- **BDD features**: `features/` directory at the workspace root, organized by domain
- **Dashboard tests**: Co-located `*.test.tsx` files

## Running Tests

```bash
cargo test                          # All Rust tests
cargo test -p quarterdeck-server    # Single crate
cargo test -- --test-threads=1      # Serial (for DB tests)
```

## Conventions

- Test function names describe the scenario: `test_classification_below_threshold_returns_unclassified`
- Use `assert_eq!` with descriptive messages
- Database tests use transactions that roll back (no test pollution)
- BDD steps use descriptive Given/When/Then, not implementation details
- Each classification test asserts both the label AND the confidence score

## Coverage Expectations

- Domain logic: high coverage (confidence scoring, privacy transforms, graph queries)
- API handlers: covered by BDD features
- Dashboard: unit tests for logic, no snapshot tests
