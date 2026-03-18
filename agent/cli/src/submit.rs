use std::io::Read;
use std::path::PathBuf;
#[cfg(feature = "claude-code")]
use std::process::Command;

use anyhow::{Context, Result};
use chrono::Utc;
use quarterdeck_core::agent::CoreAgent;

#[cfg(feature = "claude-code")]
use quarterdeck_claude_code::normalize;

// ── Public entry point ────────────────────────────────────────────────────────

/// Handle `quarterdeck hook <hook-type>`.
///
/// Called by Claude Code hooks. Reads JSON from stdin, normalizes to a
/// `CoreEvent`, and submits to the local store.
///
/// Exit contract (matches spec Section 8.5):
/// - Exit 0 on success.
/// - Exit 0 on benign conditions (paused, ignored path, unknown hook type).
/// - Exit non-zero ONLY for fatal initialization failures.
pub async fn run_hook(hook_type: &str) -> Result<()> {
    // Capture timestamp before any I/O so it's as close as possible to when
    // the hook actually fired.
    let occurred_at = Utc::now();

    // Read stdin payload.
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .context("reading stdin")?;

    // If stdin is empty, nothing to process (some hooks fire with no payload).
    if raw.trim().is_empty() {
        return Ok(());
    }

    // Initialize agent. Fatal failure = non-zero exit (propagated via `?`).
    let data_dir = resolve_data_dir();
    #[cfg(feature = "claude-code")]
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    #[cfg(feature = "claude-code")]
    let agent = CoreAgent::with_project_dir(data_dir, Some(cwd.clone()))
        .await
        .context("initializing CoreAgent")?;
    #[cfg(not(feature = "claude-code"))]
    let _ = (data_dir, CoreAgent::new); // suppress unused warnings

    #[cfg(feature = "claude-code")]
    {
        // Parse the raw JSON payload.
        let payload: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                // Malformed JSON — benign exit (don't break the hook chain).
                eprintln!("quarterdeck: failed to parse hook payload as JSON: {e}");
                return Ok(());
            }
        };

        // Detect git branch for the current working directory.
        let branch = detect_branch(&cwd);

        let cwd_str = cwd.display().to_string();

        // Normalize the raw hook payload into a CoreEvent.
        let event = match normalize(hook_type, &payload, occurred_at, branch, cwd_str) {
            Ok(ev) => ev,
            Err(e) => {
                // Normalization failed — log and exit 0 (benign).
                eprintln!("quarterdeck: failed to normalize {hook_type} payload: {e}");
                return Ok(());
            }
        };

        // Submit. Benign errors (paused, duplicate) are already swallowed inside
        // CoreAgent::submit_event; we only propagate fatal DB errors.
        if let Err(e) = agent.submit_event(event).await {
            eprintln!("quarterdeck: error submitting event: {e}");
            // Still exit 0 — a submit error must not break the hook chain.
        }
    }

    #[cfg(not(feature = "claude-code"))]
    {
        let _ = (hook_type, occurred_at);
        eprintln!("quarterdeck: built without claude-code adapter support");
    }

    Ok(())
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Resolve the data directory using the same logic as `main::resolve_data_dir`.
fn resolve_data_dir() -> PathBuf {
    dirs::data_dir()
        .map(|d| d.join("quarterdeck"))
        .unwrap_or_else(|| {
            dirs::home_dir()
                .map(|h| h.join(".quarterdeck"))
                .unwrap_or_else(|| PathBuf::from(".quarterdeck"))
        })
}

#[cfg(feature = "claude-code")]
/// Attempt to detect the current git branch for `dir`.
///
/// Returns `None` if git is not available, the directory is not a git
/// repository, or any error occurs. Failures are silent — branch detection
/// is best-effort.
fn detect_branch(dir: &std::path::Path) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()?;

    if output.status.success() {
        let branch = String::from_utf8(output.stdout).ok()?.trim().to_string();
        if branch.is_empty() || branch == "HEAD" {
            None
        } else {
            Some(branch)
        }
    } else {
        None
    }
}
