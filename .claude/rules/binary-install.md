# Binary Install

The quarterdeck agent binary runs in two contexts:
1. **`cargo run -p quarterdeck`** — uses `target/debug/quarterdeck` (freshly built)
2. **Claude Code hooks** — use `~/.local/bin/quarterdeck` (installed copy)

These can diverge silently. Any change that affects the hook binary (migrations, schema changes, new fields, config format changes) will cause hook errors if the installed binary isn't updated.

## Rule

After any `cargo build -p quarterdeck` that includes migration changes, schema changes, or store modifications, always install the binary:

```bash
cp target/debug/quarterdeck ~/.local/bin/quarterdeck
```

## When This Matters

- New migration files in `agent/core/src/store/migrations/`
- Changes to `sqlx::migrate!` embedded queries
- Changes to the hook payload handling in `submit.rs`
- Changes to `ClassifierConfig` that affect config loading

## Symptoms of Mismatch

- `UserPromptSubmit hook error` or other hook failures in Claude Code
- `migration N was previously applied but is missing in the resolved migrations`
- New turns not appearing in `quarterdeck inspect`
- Classification data missing new fields
