# AI Labeling

When classifying turns for quarterdeck (via `/ai-label` or manual review), follow these rules to ensure labels are independent and useful for improving the heuristic classifier.

## Independence Requirement

**Do NOT reverse-engineer the heuristic classifier.** Your label must come from reading the turn content — the prompt text, tool calls, file references, and bash commands — and forming your own semantic judgment. Do not consider write ratios, bash ratios, or other ToolStats metrics. The whole point is to provide an independent signal that can be compared against the rules-based system.

## Category Definitions

Classify each turn into exactly one category:

| Category | Use when the engineer is... |
|----------|---------------------------|
| `context_loading` | Reading files, docs, or codebase structure to build understanding before acting. The intent is orientation, not modification. |
| `generation` | Writing new code, scaffolding, or creating files that didn't exist. Greenfield work. |
| `iteration` | Editing existing code based on feedback, fixing review comments, refining an implementation. The code existed; now it's being improved. |
| `debugging` | Diagnosing errors, reading stack traces, investigating why something failed. May include fix attempts. |
| `exploration` | Researching how something works — trying API calls, reading library source, experimenting. Broader than context_loading; the engineer doesn't know what they're looking for yet. |
| `documentation` | Writing or updating docs, READMEs, comments, changelogs. The primary output is prose, not code. |
| `testing` | Running tests, writing test cases, validating behavior. Test authoring or test execution is the focus. |
| `code_review` | Reading diffs, reviewing changes, suggesting improvements. Read-heavy with an evaluative intent. |
| `planning` | Managing tasks, triaging issues, checking backlogs, discussing what to work on. Project management activity. |
| `discussion` | Pure conversation with no tool use. Questions, explanations, decisions made through dialogue. |
| `unclassified` | Genuinely ambiguous — the turn doesn't clearly fit any category. Use sparingly. |

## Judgment Guidelines

- **Look at intent, not mechanics.** A turn that reads 10 files could be context_loading, code_review, or debugging depending on why.
- **The prompt is the strongest signal.** What did the engineer ask for? That usually reveals intent.
- **Tool calls confirm intent.** If the prompt says "fix this bug" and the tools show Read → Edit → test run, that's debugging→iteration (classify as the dominant activity).
- **When a turn spans two activities**, classify by the primary one — what took up most of the turn or what the engineer initiated.
- **Prefer a specific label over unclassified.** If you're 60%+ confident, pick the category. Only use unclassified when genuinely torn.

## Notes Field

Always include a brief note explaining your reasoning. This is the most valuable part for improving the classifier — it tells us what signal a human/AI reader uses that the heuristic might miss.

Good: `"Engineer asked 'what tests are failing' then ran cargo test — debugging, not testing, because the intent is diagnosis"`
Bad: `"Looks like debugging"`
