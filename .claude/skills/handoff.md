# Skill: Handoff

Prepare a context handoff for the next session or another developer.

## Trigger

`/handoff`

## Process

1. Run `/retro` if not already done
2. Ensure all tack statuses are current
3. Write a handoff note to `memory/sessions/handoff-<date>.md`
4. Verify `memory/MEMORY.md` is up to date

## Handoff Note Format

```markdown
# Handoff: <date>

## Current State
Brief description of where things stand.

## What Was Done
- Completed items with tack references

## What's Next
- Priority-ordered list of next work items with tack references

## Context Needed
- Key decisions or discoveries the next session needs to know
- Any files that were being actively worked on

## Gotchas
- Known issues or tricky areas to be aware of
```
