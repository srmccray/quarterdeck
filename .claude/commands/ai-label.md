---
name: ai-label
description: AI-label turns in a quarterdeck session by reading prompt + tool calls and forming an independent classification judgment
user_invocable: true
---

# AI Label: Independent Turn Classification

Classify turns in a quarterdeck session using semantic understanding of the prompt and tool calls. Labels are stored with `method='ai'` alongside the heuristic labels for comparison.

**Important:** Read and follow `.claude/rules/ai-labeling.md` before classifying. Your labels must be independent of the heuristic classifier.

## Input

`$ARGUMENTS` should be a session ID or "all unreviewed". Examples:
- `/ai-label 07517a53-e141-46c1-a2fc-a8413bc44a9e` — label all turns in this session
- `/ai-label 07517a53 turns 3-8` — label specific turns
- `/ai-label recent` — label turns from the most recent session

## Process

### 1. Load Session Data

```bash
# Get the session's turns with full detail
quarterdeck inspect --session <session-id> --json
```

If `--json` isn't available, use the SQLite database directly:

```sql
sqlite3 "/Users/stephen/Library/Application Support/quarterdeck/agent.db" "
SELECT t.ordinal, t.tool_stats,
       rp.prompt_text,
       c.category_id as heuristic_category,
       printf('%.2f', c.confidence) as heuristic_confidence
FROM turns t
LEFT JOIN raw_prompts rp ON rp.turn_id = t.id
LEFT JOIN classifications c ON c.turn_id = t.id AND c.method = 'heuristic'
JOIN sessions s ON s.id = t.session_id
WHERE s.session_key = '<session-id>'
ORDER BY t.ordinal;
"
```

Also fetch tool details for each turn:

```sql
sqlite3 "/Users/stephen/Library/Application Support/quarterdeck/agent.db" "
SELECT t.ordinal, bc.command, bc.exit_code
FROM bash_commands bc
JOIN turns t ON t.id = bc.turn_id
JOIN sessions s ON s.id = t.session_id
WHERE s.session_key = '<session-id>'
ORDER BY t.ordinal, bc.ordinal;
"
```

```sql
sqlite3 "/Users/stephen/Library/Application Support/quarterdeck/agent.db" "
SELECT t.ordinal, fr.path_display, fr.tool, fr.action
FROM file_references fr
JOIN turns t ON t.id = fr.turn_id
JOIN sessions s ON s.id = t.session_id
WHERE s.session_key = '<session-id>'
ORDER BY t.ordinal;
"
```

### 2. Get Turn IDs

You need the actual turn UUIDs to POST labels:

```sql
sqlite3 "/Users/stephen/Library/Application Support/quarterdeck/agent.db" "
SELECT t.ordinal, t.id
FROM turns t
JOIN sessions s ON s.id = t.session_id
WHERE s.session_key = '<session-id>'
ORDER BY t.ordinal;
"
```

### 3. Classify Each Turn

For each turn, read the prompt text + tool calls + file references and determine the category per the rules in `.claude/rules/ai-labeling.md`.

**Do NOT look at the heuristic classification before forming your judgment.** Read the prompt and tool data first, decide your label, then you may compare.

### 4. Store Labels

For each turn, POST the AI label:

```bash
curl -s -X POST "http://localhost:9400/api/turns/<turn-id>/classification" \
  -H "Content-Type: application/json" \
  -d '{"category_id": "<category>", "method": "ai", "notes": "<reasoning>"}'
```

Or if the UI server isn't running, announce the labels and let the user store them manually.

### 5. Report Summary

After labeling all turns, produce a summary:

```
## AI Labeling Summary: Session <id>

| Turn | Prompt (truncated) | Heuristic | AI Label | Agree? | Notes |
|------|-------------------|-----------|----------|--------|-------|
| 1    | "fix the auth..." | debugging | debugging | ✓ | ... |
| 2    | "what tasks..."   | unclassified | planning | ✗ | ... |

**Agreement rate**: X/Y turns (Z%)
**Disagreements**: [list which turns and why]
```

## Batch Safety

If the session has more than 12 turns, process in chunks of 6-8 per the batch-safety rule. Write intermediate results to `.claude/tackline/memory/scratch/ai-label-<session-short-id>.md` between chunks.

## Guidelines

- **Independence is the point.** If your labels always match the heuristic, you're not adding value. Disagree when warranted.
- **Notes are the most valuable output.** They teach us what semantic signals the heuristic is missing.
- **Discussion turns (0 tool calls) still need labeling.** Read the prompt — it might be planning, context_loading (asking a question about the code), or actual discussion.
- **Don't agonize.** Spend ~10 seconds of reasoning per turn. If it's ambiguous, pick the best fit and note the ambiguity.
