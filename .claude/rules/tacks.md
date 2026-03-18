# Tacks CLI Reference

Use `tk` for all task tracking. Never guess at flags — run `tk <subcommand> --help` if unsure.

## Commands

### Viewing Tasks

```bash
tk list                          # Open tasks (default)
tk list -a                       # All tasks including closed
tk list -s in_progress           # Filter by status: open, in_progress, done, blocked
tk list -p 1                     # Filter by priority: 0=critical, 1=high, 2=medium, 3=low
tk list -t epic                  # Filter by tag
tk list --parent <ID>            # Children of a specific parent

tk show <ID>                     # Full detail for one task
tk children <ID>                 # List child tasks of a parent
tk ready                         # Tasks with no open blockers (ready to work)
tk ready -l 5                    # Limit to 5 ready tasks
tk blocked                       # Tasks with unresolved blockers
tk epic                          # Epic progress (tasks tagged "epic" with child stats)
tk stats                         # Counts by status, priority, and tag
tk stats --oneline               # Compact single-line summary
tk prime                         # AI-optimized context dump for session bootstrap
```

### Creating Tasks

```bash
tk create "Title"                              # Create with default priority (2=medium)
tk create "Title" -p 1                         # Priority: 0=critical, 1=high, 2=medium, 3=low
tk create "Title" -d "Description"             # With description
tk create "Title" -t "epic,phase-1"            # With tags (comma-separated)
tk create "Title" --parent <ID>                # As subtask of parent
```

There is no `tk add` command. The command is `tk create`.

### Updating Tasks

```bash
tk update <ID> --title "New title"
tk update <ID> -s in_progress                  # Status: open, in_progress, done, blocked
tk update <ID> -p 0                            # Change priority
tk update <ID> -d "New description"            # Change description
tk update <ID> --claim                         # Set assignee + status to in_progress
tk update <ID> --assignee "name"               # Set assignee only
tk update <ID> --add-tags "tag1,tag2"          # Add tags
tk update <ID> --remove-tags "tag1"            # Remove tags
tk update <ID> --notes "Working notes"         # Overwrite working notes
tk update <ID> --parent <PARENT_ID>            # Reparent under another task
tk update <ID> --parent none                   # Promote to top-level
```

### Closing Tasks

```bash
tk close <ID>                                  # Close as done (default)
tk close <ID> -r duplicate                     # Reason: done, duplicate, absorbed, stale, superseded
tk close <ID> -c "Closing comment"             # With comment
tk close <ID> --force                          # Force close even with open dependents
```

### Dependencies

```bash
tk dep add <BLOCKED> <BLOCKER>                 # BLOCKED is blocked by BLOCKER
tk dep remove <BLOCKED> <BLOCKER>              # Remove dependency
```

The argument order is `<child> <parent>` — the first task is blocked BY the second.

### Comments

```bash
tk comment <ID> "Comment text"                 # Add a comment to a task
```

## Common Mistakes to Avoid

- **`tk add`** does not exist → use `tk create`
- **`tk done`** does not exist → use `tk close <ID>`
- **`tk start`** does not exist → use `tk update <ID> --claim`
- **`tk block`** does not exist → use `tk dep add <child> <parent>`
- **`tk tag`** does not exist → use `tk update <ID> --add-tags "tag"`
- **Priority is numeric**: 0=critical, 1=high, 2=medium, 3=low (not strings)
- **Status values**: `open`, `in_progress`, `done`, `blocked` (underscore, not hyphen)
- **Close reasons**: `done`, `duplicate`, `absorbed`, `stale`, `superseded`
- **Dep order**: `tk dep add <blocked-task> <blocking-task>` — blocked first, blocker second

## Global Options

All commands accept `--json` for JSON output. The `--db <PATH>` flag overrides the database location.
