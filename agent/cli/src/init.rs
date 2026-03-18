use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use quarterdeck_core::agent::CoreAgent;
use quarterdeck_core::privacy::DEFAULT_IGNORE_PATTERNS;
use serde_json::Value;

// ── Hook command ──────────────────────────────────────────────────────────────

/// The command written into Claude Code settings.json for each hook type.
///
/// Uses the absolute path of the running binary so hooks survive $PATH changes.
fn hook_command(binary_path: &Path, hook_subcommand: &str) -> String {
    format!("{} hook {}", binary_path.display(), hook_subcommand)
}

/// Map from Claude Code hook type key to the `quarterdeck hook <subcommand>` argument.
const HOOK_TYPES: &[(&str, &str)] = &[
    ("SessionStart", "session-start"),
    ("SessionEnd", "session-end"),
    ("PostToolUse", "post-tool-use"),
    ("UserPromptSubmit", "user-prompt-submit"),
    ("PreCompact", "pre-compact"),
];

// ── Public entry point ────────────────────────────────────────────────────────

/// Run the `quarterdeck init` command.
///
/// Steps:
/// 1. Ensure the data directory exists and initialize the SQLite store.
/// 2. Create `.quarterdeck/` in the project directory with a default ignore file.
/// 3. Detect Claude Code installation.
/// 4. Install hooks unless `--no-hooks` was passed.
/// 5. Print success messages.
pub async fn run(
    project_dir: &Path,
    data_dir: PathBuf,
    project_level: bool,
    no_hooks: bool,
) -> Result<()> {
    let project_dir = project_dir
        .canonicalize()
        .with_context(|| format!("resolving project directory: {}", project_dir.display()))?;

    // Step 1 — Initialize store (creates data_dir, runs migrations, generates salt).
    println!("Initializing data store at {}", data_dir.display());
    let _agent = CoreAgent::with_project_dir(data_dir.clone(), Some(project_dir.clone()))
        .await
        .context("initializing CoreAgent")?;
    println!("  Store ready.");

    // Step 2 — Create .quarterdeck/ignore with default patterns.
    create_project_config(&project_dir)?;

    // Step 3 — Detect Claude Code.
    let claude_code_detected = detect_claude_code(&project_dir);

    if claude_code_detected {
        println!("Detected: Claude Code");
    } else {
        println!("Claude Code: not detected (no ~/.claude/ or .claude/ directory found)");
    }

    // Step 4 — Install hooks.
    if !no_hooks {
        if claude_code_detected {
            let settings_path = resolve_settings_path(&project_dir, project_level);
            install_claude_code_hooks(&settings_path)
                .with_context(|| format!("installing hooks into {}", settings_path.display()))?;
            println!("  Hooks installed: {}", settings_path.display());
        } else {
            println!("  Skipping hook installation (Claude Code not detected).");
            println!("  You can install hooks manually by re-running `quarterdeck init` after");
            println!("  installing Claude Code, or use `--no-hooks` to suppress this message.");
        }
    } else {
        println!("  Hook installation skipped (--no-hooks).");
    }

    // Step 5 — Consent notice and success.
    println!();
    println!(
        "Quarterdeck will capture your Claude Code session turns locally. \
         Your prompts are stored only on this machine. \
         You can pause capture at any time with `quarterdeck pause`."
    );
    println!();
    println!("Quarterdeck initialized. Run `quarterdeck status` to verify.");

    Ok(())
}

// ── Project config ────────────────────────────────────────────────────────────

/// Create `.quarterdeck/` directory and a default `ignore` file in `project_dir`.
///
/// If the ignore file already exists it is left unchanged (idempotent).
fn create_project_config(project_dir: &Path) -> Result<()> {
    let qd_dir = project_dir.join(".quarterdeck");
    std::fs::create_dir_all(&qd_dir)
        .with_context(|| format!("creating {}", qd_dir.display()))?;

    let ignore_path = qd_dir.join("ignore");
    if !ignore_path.exists() {
        std::fs::write(&ignore_path, DEFAULT_IGNORE_PATTERNS)
            .with_context(|| format!("writing {}", ignore_path.display()))?;
        println!("  Created {}", ignore_path.display());
    } else {
        println!("  {} already exists, leaving unchanged.", ignore_path.display());
    }

    Ok(())
}

// ── Claude Code detection ─────────────────────────────────────────────────────

/// Return `true` if Claude Code appears to be installed.
///
/// Checks for `~/.claude/` (user-level) or `.claude/` in the project directory.
fn detect_claude_code(project_dir: &Path) -> bool {
    // User-level: CLAUDE_CONFIG_DIR env var, or ~/.claude/
    let user_claude = std::env::var("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            dirs::home_dir()
                .map(|h| h.join(".claude"))
                .unwrap_or_default()
        });

    if user_claude.exists() {
        return true;
    }

    // Project-level: .claude/ in the project directory.
    project_dir.join(".claude").exists()
}

// ── Settings path resolution ──────────────────────────────────────────────────

/// Determine which settings.json to write hooks into.
///
/// - `--project` flag: `.claude/settings.json` in the project directory.
/// - Default (user-level): `~/.claude/settings.json` (or CLAUDE_CONFIG_DIR).
fn resolve_settings_path(project_dir: &Path, project_level: bool) -> PathBuf {
    if project_level {
        return project_dir.join(".claude").join("settings.json");
    }

    std::env::var("CLAUDE_CONFIG_DIR")
        .map(|d| PathBuf::from(d).join("settings.json"))
        .unwrap_or_else(|_| {
            dirs::home_dir()
                .map(|h| h.join(".claude").join("settings.json"))
                .expect("could not determine home directory")
        })
}

// ── Hook installation ─────────────────────────────────────────────────────────

/// Install Quarterdeck hooks into the Claude Code settings.json at `settings_path`.
///
/// Merges with existing settings — does not overwrite other hooks or keys.
/// Idempotent: duplicate hook commands are not added.
pub fn install_claude_code_hooks(settings_path: &Path) -> Result<()> {
    let binary_path = current_binary_path()?;

    // Read existing settings, or start with an empty object.
    let mut settings: Value = if settings_path.exists() {
        let raw = std::fs::read_to_string(settings_path)
            .with_context(|| format!("reading {}", settings_path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("parsing JSON in {}", settings_path.display()))?
    } else {
        // Ensure parent directory exists before we write.
        if let Some(parent) = settings_path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        Value::Object(serde_json::Map::new())
    };

    // Claude Code settings.json nests hook events inside a "hooks" wrapper key.
    // Each event key maps to an array of hook definitions with "matcher" and "hooks".
    //
    // Correct format:
    // {
    //   "hooks": {
    //     "PostToolUse": [{ "matcher": "*", "hooks": [{ "type": "command", "command": "..." }] }]
    //   }
    // }
    let hooks = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json root is not a JSON object"))?
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("settings.json \"hooks\" is not a JSON object"))?;

    for (hook_type, subcommand) in HOOK_TYPES {
        let command = hook_command(&binary_path, subcommand);

        // Build the hook entry per Claude Code's settings format:
        // { "matcher": "*", "hooks": [{ "type": "command", "command": "<command>" }] }
        let entry = serde_json::json!({
            "matcher": "*",
            "hooks": [{ "type": "command", "command": command }]
        });

        // Ensure the hook type key maps to an array inside "hooks".
        let arr = hooks
            .entry(*hook_type)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| {
                anyhow::anyhow!("settings.json hooks.{hook_type} is not an array")
            })?;

        // Idempotency: don't add duplicate entries (match on command string).
        let already_installed = arr.iter().any(|v| {
            v["hooks"]
                .as_array()
                .map(|hooks| {
                    hooks.iter().any(|h| {
                        h["command"]
                            .as_str()
                            .map(|c| c.contains("quarterdeck"))
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false)
        });

        if !already_installed {
            arr.push(entry);
        }
    }

    let output = serde_json::to_string_pretty(&settings)
        .context("serializing updated settings.json")?;
    std::fs::write(settings_path, output)
        .with_context(|| format!("writing {}", settings_path.display()))?;

    Ok(())
}

/// Return the absolute path of the currently running binary.
///
/// Falls back to `std::env::current_exe()` which resolves symlinks on most
/// platforms.
fn current_binary_path() -> Result<PathBuf> {
    std::env::current_exe().context("resolving path to current binary")
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn make_tmp() -> TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    // ── create_project_config ─────────────────────────────────────────────────

    #[test]
    fn test_init_creates_quarterdeck_ignore_with_default_patterns() {
        let tmp = make_tmp();
        create_project_config(tmp.path()).expect("create_project_config");

        let ignore_path = tmp.path().join(".quarterdeck").join("ignore");
        assert!(ignore_path.exists(), ".quarterdeck/ignore should be created");

        let contents = fs::read_to_string(&ignore_path).expect("read ignore");
        assert!(
            contents.contains("*.env"),
            "ignore file should contain default *.env pattern"
        );
        assert!(
            contents.contains("credentials.json"),
            "ignore file should contain credentials.json pattern"
        );
    }

    #[test]
    fn test_init_does_not_overwrite_existing_ignore_file() {
        let tmp = make_tmp();
        let qd_dir = tmp.path().join(".quarterdeck");
        fs::create_dir_all(&qd_dir).expect("create .quarterdeck");
        let ignore_path = qd_dir.join("ignore");
        fs::write(&ignore_path, "custom-pattern\n").expect("write custom ignore");

        create_project_config(tmp.path()).expect("create_project_config");

        let contents = fs::read_to_string(&ignore_path).expect("read ignore");
        assert_eq!(
            contents, "custom-pattern\n",
            "existing ignore file should not be overwritten"
        );
    }

    #[test]
    fn test_init_creates_data_directory_if_absent() {
        let tmp = make_tmp();
        let data_dir = tmp.path().join("data").join("nested");
        // data_dir does not exist yet — CoreAgent::new should create it.
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let project_dir = tmp.path().to_path_buf();
        rt.block_on(CoreAgent::with_project_dir(data_dir.clone(), Some(project_dir)))
            .expect("agent init should create data dir");

        assert!(data_dir.exists(), "data directory should be created by agent init");
    }

    // ── install_claude_code_hooks ─────────────────────────────────────────────

    #[test]
    fn test_hook_installation_creates_settings_json_when_absent() {
        let tmp = make_tmp();
        let settings_path = tmp.path().join(".claude").join("settings.json");

        install_claude_code_hooks(&settings_path).expect("install hooks");

        assert!(settings_path.exists(), "settings.json should be created");

        let raw = fs::read_to_string(&settings_path).expect("read settings");
        let value: Value = serde_json::from_str(&raw).expect("parse settings");
        let hooks = value["hooks"].as_object().expect("hooks object");

        for (hook_type, _) in HOOK_TYPES {
            assert!(
                hooks.contains_key(*hook_type),
                "settings.json hooks should contain hook type: {hook_type}"
            );
            // Verify matcher field is present
            let arr = value["hooks"][hook_type].as_array().expect("array");
            assert!(
                arr[0]["matcher"].as_str() == Some("*"),
                "hook entry should have matcher: '*'"
            );
        }
    }

    #[test]
    fn test_hook_installation_merges_with_existing_settings() {
        let tmp = make_tmp();
        let claude_dir = tmp.path().join(".claude");
        fs::create_dir_all(&claude_dir).expect("create .claude");
        let settings_path = claude_dir.join("settings.json");

        // Write an existing settings file with a user-defined key.
        let existing = serde_json::json!({
            "model": "claude-opus-4-5",
            "hooks": {
                "PostToolUse": [
                    { "matcher": "*", "hooks": [{ "type": "command", "command": "my-existing-hook" }] }
                ]
            }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&existing).unwrap())
            .expect("write existing settings");

        install_claude_code_hooks(&settings_path).expect("install hooks");

        let raw = fs::read_to_string(&settings_path).expect("read settings");
        let value: Value = serde_json::from_str(&raw).expect("parse settings");

        // Existing non-hook key preserved.
        assert_eq!(
            value["model"].as_str(),
            Some("claude-opus-4-5"),
            "existing model key should be preserved"
        );

        // Existing PostToolUse hook preserved.
        let post_tool_hooks = value["hooks"]["PostToolUse"].as_array().expect("array");
        let has_existing = post_tool_hooks.iter().any(|v| {
            v["hooks"][0]["command"].as_str() == Some("my-existing-hook")
        });
        assert!(has_existing, "existing PostToolUse hook should be preserved");

        // Quarterdeck hook also present.
        let has_qd = post_tool_hooks.iter().any(|v| {
            v["hooks"][0]["command"]
                .as_str()
                .map(|c| c.contains("post-tool-use"))
                .unwrap_or(false)
        });
        assert!(has_qd, "quarterdeck post-tool-use hook should be added");
    }

    #[test]
    fn test_hook_installation_is_idempotent_no_duplicate_hooks() {
        let tmp = make_tmp();
        let settings_path = tmp.path().join(".claude").join("settings.json");

        // Run twice.
        install_claude_code_hooks(&settings_path).expect("first install");
        install_claude_code_hooks(&settings_path).expect("second install");

        let raw = fs::read_to_string(&settings_path).expect("read settings");
        let value: Value = serde_json::from_str(&raw).expect("parse settings");

        // Each hook type should have exactly one entry from quarterdeck.
        for (hook_type, subcommand) in HOOK_TYPES {
            let arr = value["hooks"][hook_type].as_array().expect("array");
            let qd_count = arr.iter().filter(|v| {
                v["hooks"][0]["command"]
                    .as_str()
                    .map(|c| c.contains(subcommand))
                    .unwrap_or(false)
            }).count();
            assert_eq!(
                qd_count, 1,
                "hook type {hook_type} should have exactly one quarterdeck entry, got {qd_count}"
            );
        }
    }

    #[test]
    fn test_hook_command_contains_hook_subcommand() {
        let binary = PathBuf::from("/usr/local/bin/quarterdeck");
        let cmd = hook_command(&binary, "post-tool-use");
        assert!(
            cmd.contains("post-tool-use"),
            "hook command should contain the subcommand"
        );
        assert!(
            cmd.contains("/usr/local/bin/quarterdeck"),
            "hook command should contain the absolute binary path"
        );
    }

    // ── Full init run ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_init_run_creates_store_and_ignore_file() {
        let tmp = make_tmp();
        let project_dir = tmp.path().to_path_buf();
        let data_dir = tmp.path().join("data");

        // Run init with no hooks (avoids writing to ~/.claude/settings.json).
        run(&project_dir, data_dir.clone(), false, true)
            .await
            .expect("init run");

        // Store directory created.
        assert!(data_dir.exists(), "data directory should exist after init");

        // SQLite file created.
        assert!(
            data_dir.join("agent.db").exists(),
            "agent.db should exist after init"
        );

        // .quarterdeck/ignore created.
        assert!(
            project_dir.join(".quarterdeck").join("ignore").exists(),
            ".quarterdeck/ignore should exist after init"
        );
    }
}
