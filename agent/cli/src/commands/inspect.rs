use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;
use serde_json::json;

/// Run the `inspect` command.
///
/// Lists turns with optional filters. Each turn is shown with its
/// classification, tool statistics, and (when `full` is true) the file
/// references and evidence strings.
pub async fn run(
    data_dir: &Path,
    limit: i64,
    session_id: Option<String>,
    category: Option<String>,
    full: bool,
    json: bool,
) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    let acc = agent.store().lock().await;

    let turns = acc
        .store()
        .list_turns(limit, 0, session_id.as_deref(), category.as_deref())
        .await?;

    if json {
        let mut turn_objects = Vec::with_capacity(turns.len());
        for turn in &turns {
            let classification =
                acc.store().get_classification_for_turn(&turn.id).await?;
            let file_refs = if full {
                acc.store().get_file_references_for_turn(&turn.id).await?
            } else {
                vec![]
            };

            let file_refs_json: Vec<_> = file_refs
                .iter()
                .map(|r| {
                    json!({
                        "path": r.path_cleartext,
                        "action": r.action,
                        "tool_name": r.tool_name,
                        "lines_changed": r.lines_changed,
                    })
                })
                .collect();

            let classification_json = classification.as_ref().map(|c| {
                json!({
                    "category_id": c.category_id,
                    "confidence": c.confidence,
                    "method": c.method,
                    "runner_up_category_id": c.runner_up_category_id,
                    "runner_up_confidence": c.runner_up_confidence,
                    "evidence": c.evidence,
                })
            });

            turn_objects.push(json!({
                "id": turn.id,
                "session_id": turn.session_id,
                "ordinal": turn.ordinal,
                "started_at": turn.started_at,
                "ended_at": turn.ended_at,
                "duration_ms": turn.duration_ms,
                "event_count": turn.event_count,
                "tool_stats": turn.tool_stats,
                "intent_label": turn.intent_label,
                "classification": classification_json,
                "file_references": file_refs_json,
            }));
        }
        println!("{}", serde_json::to_string_pretty(&turn_objects)?);
        return Ok(());
    }

    if turns.is_empty() {
        println!("No turns found.");
        return Ok(());
    }

    for turn in &turns {
        let classification =
            acc.store().get_classification_for_turn(&turn.id).await?;

        let duration_label = format_duration(turn.duration_ms);
        let session_short = &turn.session_id[..turn.session_id.len().min(8)];
        let started_label = turn.started_at.format("%Y-%m-%d %H:%M").to_string();

        println!(
            "Turn #{:3}  [session {}]  {}  duration: {}",
            turn.ordinal, session_short, started_label, duration_label
        );

        if let Some(c) = &classification {
            println!(
                "  Classification: {} (confidence: {:.2}, method: {})",
                c.category_id, c.confidence, c.method
            );

            if full && !c.evidence.is_empty() {
                for ev in &c.evidence {
                    println!("    Evidence: {ev}");
                }
                if let Some(ruc) = &c.runner_up_category_id {
                    let ruf = c.runner_up_confidence.unwrap_or(0.0);
                    println!("    Runner-up: {ruc} ({ruf:.2})");
                }
            }
        } else {
            println!("  Classification: none");
        }

        // Tool stats summary line
        let ts = &turn.tool_stats;
        let tool_summary = format_tool_counts(ts);
        println!(
            "  Tool calls: {}  ({})",
            ts.total_tool_calls, tool_summary
        );
        println!(
            "  Files: {} unique  write_ratio: {:.2}",
            ts.unique_file_count, ts.write_ratio
        );

        if full {
            let file_refs =
                acc.store().get_file_references_for_turn(&turn.id).await?;
            if !file_refs.is_empty() {
                println!("  Files touched:");
                for r in &file_refs {
                    let path = r.path_cleartext.as_deref().unwrap_or("<redacted>");
                    let lines = r
                        .lines_changed
                        .map(|n| format!("  ({n:+} lines)"))
                        .unwrap_or_default();
                    println!("    [{:6}]  {path}{lines}", r.action);
                }
            }
        }

        println!();
    }

    Ok(())
}

/// Format duration_ms into a human-readable string: "42s", "1m 23s", etc.
fn format_duration(duration_ms: Option<i64>) -> String {
    match duration_ms {
        None => "unknown".to_string(),
        Some(ms) => {
            let secs = ms / 1000;
            if secs < 60 {
                format!("{secs}s")
            } else {
                let m = secs / 60;
                let s = secs % 60;
                format!("{m}m {s:02}s")
            }
        }
    }
}

/// Produce a compact tool-count summary, e.g. "Write×3, Read×4, Bash×1".
fn format_tool_counts(ts: &quarterdeck_core::types::ToolStats) -> String {
    let mut pairs: Vec<(String, u32)> = ts
        .tool_counts
        .iter()
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    // Sort by count descending, then name ascending for stability.
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    pairs
        .iter()
        .map(|(name, count)| format!("{name}\u{00d7}{count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use quarterdeck_core::types::ToolStats;
    use std::collections::HashMap;

    #[test]
    fn test_format_duration_none() {
        assert_eq!(format_duration(None), "unknown");
    }

    #[test]
    fn test_format_duration_seconds() {
        assert_eq!(format_duration(Some(42_000)), "42s");
    }

    #[test]
    fn test_format_duration_minutes_and_seconds() {
        assert_eq!(format_duration(Some(83_000)), "1m 23s");
    }

    #[test]
    fn test_format_tool_counts_sorted_by_count_desc() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 4u32);
        tool_counts.insert("Write".to_string(), 3u32);
        tool_counts.insert("Bash".to_string(), 1u32);
        let ts = ToolStats { tool_counts, total_tool_calls: 8, ..Default::default() };
        let label = format_tool_counts(&ts);
        // Read is highest, so it should come first.
        assert!(
            label.starts_with("Read"),
            "expected Read first, got: {label}"
        );
    }

    #[tokio::test]
    async fn test_inspect_empty_store_prints_no_turns_message() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run(tmp.path(), 10, None, None, false, false)
            .await
            .expect("inspect");
    }

    #[tokio::test]
    async fn test_inspect_json_empty_store_returns_empty_array() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Run redirecting stdout isn't easy in unit tests; at minimum it must not panic.
        run(tmp.path(), 10, None, None, false, true)
            .await
            .expect("inspect json");
    }
}
