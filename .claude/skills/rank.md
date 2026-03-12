# Skill: Rank

Prioritize a list of items using explicit criteria.

## Trigger

`/rank <items or distill-output>`

## Process

1. **Define criteria**: What dimensions matter? (effort, impact, risk, dependency order)
2. **Score**: Rate each item against each criterion
3. **Order**: Produce a ranked list with rationale
4. **Output**: Write to `memory/scratch/rank-<topic>.md`

## Output Format

```markdown
# Rank: <topic>

## Criteria
- Criterion 1 (weight: high/medium/low)
- Criterion 2 (weight: high/medium/low)

## Ranked Items
1. **Item** -- rationale (scores: impact=H, effort=L, risk=L)
2. **Item** -- rationale (scores: impact=H, effort=M, risk=M)
...
```
