# Skill: Status

Orient a new session in the current project state.

## Trigger

`/status`

## Process

1. Run `tk stats` and `tk list` to see backlog state
2. Check `git status` and `git log --oneline -5` for recent work
3. Read `memory/MEMORY.md` for persistent context
4. Check `memory/sessions/pre-compact.md` for any interrupted work
5. Check `memory/scratch/` for any in-progress skill outputs

## Output

```markdown
# Status

## Backlog
- N tacks total, N ready, N in progress, N done

## Recent Work
- Last N commits: ...

## In Progress
- Any interrupted skills or scratch files

## Recommended Next Action
- What to work on next based on priority and state
```
