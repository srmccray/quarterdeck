# Classifier Versioning

When modifying the heuristic classifier rules or scoring weights, always bump the version.

## Version Location

`agent/core/config/classifier_defaults.toml` — the `version` field at the top of the file.

## When to Bump

Bump the version when ANY of these change:
- Scoring rules (weights, conditions, thresholds) in `classifier_defaults.toml`
- Category definitions added or removed
- Global parameters (confidence_threshold, scale_factors, promotion threshold)
- Condition evaluation logic in `classifier.rs` (new condition types, changed semantics)
- ToolStats fields that feed into classification (new boolean flags, new ratios)

Do NOT bump for changes that don't affect classification output (comments, formatting, docs, test-only changes).

## How to Bump

Use semver: `MAJOR.MINOR.PATCH`
- **PATCH** (0.0.1 → 0.0.2): Tuning weights, adjusting thresholds, fixing a misclassification
- **MINOR** (0.0.2 → 0.1.0): Adding a new category, adding new condition types, adding new ToolStats signals
- **MAJOR** (0.1.0 → 1.0.0): Changing the scoring model fundamentally, breaking comparison with prior versions

## After Bumping

1. Rebuild: `cargo build -p quarterdeck`
2. Install: `cp target/debug/quarterdeck ~/.local/bin/quarterdeck`
3. **Do NOT reclassify.** Let new turns accumulate under the new version organically. Old turns keep their old version labels — this is how we compare accuracy across versions.
4. Check accuracy over time: `quarterdeck accuracy`

## Why This Matters

Every classification row stores the version that produced it. Without bumping, new rules get attributed to the old version, corrupting accuracy-over-time tracking.

**Do not reclassify existing turns** — old classifications are the baseline. Reclassifying overwrites them, destroying the version-over-version comparison data that `quarterdeck accuracy` depends on.
