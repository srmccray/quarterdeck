# Skill: Blossom

Spike-driven exploration for unfamiliar areas of the Quarterdeck codebase.

## Trigger

`/blossom <goal>`

## Process

1. **Scope**: Define the spike boundary. What are you trying to learn? What is explicitly out of scope?
2. **Timeboxed exploration**: Read code, run tests, trace data flow. Stay within the spike boundary.
3. **Capture findings**: Write a spike report to `memory/scratch/blossom-<topic>.md` with:
   - What you learned
   - Key files and their roles
   - Decisions or patterns discovered
   - Open questions
4. **Recommend**: Propose next steps based on findings.

## Quarterdeck Spike Areas

- **Agent hooks**: How Claude Code hooks work, what events are available
- **Ingest pipeline**: Payload validation, idempotency, schema versioning
- **Classification**: Heuristic rules, confidence scoring, LLM fallback
- **Graph builder**: Node/edge creation, materialized views, rebuild strategy
- **Privacy transforms**: Hashing, consent enforcement, data deletion
- **Identity/RBAC**: Auth flow, consent tracking, audit log
- **Dashboard data flow**: API client, state management, visualization

## Rules

- Write findings BEFORE recommending next steps (compaction resilience)
- Stay within the declared spike boundary
- If you discover something that affects another domain, note it but don't explore it
