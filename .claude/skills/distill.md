# Skill: Distill

Compress gathered information into actionable insights.

## Trigger

`/distill <gather-output or topic>`

## Process

1. **Read input**: Load the gather output or specified source material
2. **Extract patterns**: Identify themes, conflicts, dependencies, and priorities
3. **Compress**: Produce a distilled summary with clear categories
4. **Output**: Write to `memory/scratch/distill-<topic>.md`

## Output Format

```markdown
# Distill: <topic>

## Key Patterns
- Pattern 1: explanation
- Pattern 2: explanation

## Conflicts / Tensions
- Tension between X and Y

## Dependencies
- A depends on B because...

## Recommendations
1. Recommendation with rationale
```
