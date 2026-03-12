# Skill: Gather

Structured information collection across the codebase or external sources.

## Trigger

`/gather <topic>`

## Process

1. **Define scope**: What information are you collecting? What sources?
2. **Collect**: Systematically read files, grep patterns, check configs. Track what you've checked.
3. **Organize**: Write findings to `memory/scratch/gather-<topic>.md` in a structured format.
4. **Summarize**: State what you found, what you didn't find, and confidence levels.

## Output Format

```markdown
# Gather: <topic>

## Sources Checked
- [x] source 1 -- finding
- [x] source 2 -- finding
- [ ] source 3 -- not found / not applicable

## Findings
1. Finding with confidence level (CONFIRMED / LIKELY / POSSIBLE)

## Gaps
- What couldn't be determined
```

## Batch Safety

If gathering across more than 12 items, chunk into groups of 8-10 and write each chunk before continuing.
