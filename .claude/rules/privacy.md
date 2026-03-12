---
paths:
  - "agent/**"
  - "server/identity/**"
  - "server/ingest/**"
  - "server/api/**"
---

# Privacy by Design

## Core Invariants

These are NOT guidelines. They are hard constraints enforced in code.

1. **No code content transmitted.** The agent NEVER sends code content, terminal output, prompt text, or LLM responses.
2. **File paths hashed by default.** Cleartext paths require explicit engineer opt-in.
3. **Consent at the data layer.** Privacy controls are enforced in the API/data layer, not the UI. A missing UI toggle must not leak data.
4. **Graceful degradation.** The product must remain useful when most engineers share only hashed paths and minimal metadata.
5. **Data deletion is real.** `quarterdeck purge` and API deletion endpoints must remove ALL of an engineer's data, including derived graph edges.

## What the Agent Transmits (Default)

- Event type (tool used)
- File path hash (SHA-256)
- Duration
- Success/failure boolean
- Files touched (hashed, from git state)
- Branch reference
- Ticket ID (parsed from branch name)

## What Requires Explicit Opt-In

- Cleartext file paths
- Per-session detail visible to managers
- Manager drill-down into individual engineer summaries
- Function/symbol-level context

## Testing Privacy

Every new field added to the agent payload MUST have a test asserting it respects the consent model. Default consent = minimal data only.
