# Skill: Review

Structured code review against Quarterdeck's architectural rules and conventions.

## Trigger

`/review <file, module, or PR>`

## Process

1. **Read the code** under review
2. **Check against rules**: architecture.md, privacy.md, bdd-first.md, testing.md
3. **Categorize findings**:
   - **Blocker**: Violates a hard constraint (privacy invariant, import rule, missing BDD spec)
   - **Issue**: Likely bug or significant style violation
   - **Suggestion**: Improvement that isn't blocking
4. **Report**: Structured output with file locations and specific recommendations

## Review Checklist

- [ ] Domain boundaries respected (no cross-domain imports)
- [ ] API handlers are thin (no business logic)
- [ ] Controlled vocabulary used (session, classification, engineer)
- [ ] File names describe contents, not patterns
- [ ] Privacy invariants upheld (no code content, paths hashed by default)
- [ ] BDD feature file exists for API endpoints
- [ ] Spec written before implementation (OpenAPI, protobuf, schema)
- [ ] Tests exist for domain logic
- [ ] Confidence scores and method indicators on classifications
- [ ] Consent checks at API layer for gated data

## Output Format

```markdown
# Review: <target>

## Blockers
- [file:line] Description and fix

## Issues
- [file:line] Description and fix

## Suggestions
- [file:line] Description

## Verdict
APPROVE / REQUEST_CHANGES / NEEDS_DISCUSSION
```
