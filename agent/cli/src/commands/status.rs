use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;
use serde_json::json;

/// Run the `status` command.
///
/// Prints local store health, capture state, and a classification breakdown.
pub async fn run(data_dir: &Path, json: bool) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    let paused = agent.is_paused().await?;

    let acc = agent.store().lock().await;
    let stats = acc.store().stats().await?;
    drop(acc);

    // Compute DB file size.
    let db_path = data_dir.join("agent.db");
    let db_size_bytes: u64 = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);

    if json {
        let obj = json!({
            "paused": paused,
            "total_events": stats.total_events,
            "total_sessions": stats.total_sessions,
            "total_turns": stats.total_turns,
            "classified_turns": stats.classified_turns,
            "unclassified_turns": stats.unclassified_turns,
            "data_dir": data_dir.display().to_string(),
            "db_size_bytes": db_size_bytes,
        });
        println!("{}", serde_json::to_string_pretty(&obj)?);
        return Ok(());
    }

    let state_label = if paused { "paused" } else { "active" };
    let db_size_label = format_bytes(db_size_bytes);

    let classified_pct = if stats.total_turns > 0 {
        stats.classified_turns * 100 / stats.total_turns
    } else {
        0
    };
    let unclassified_pct = 100 - classified_pct;

    println!("Quarterdeck Status");
    println!("{}", "=".repeat(18));
    println!("State:          {state_label}");
    println!("Data dir:       {}", data_dir.display());
    println!("DB size:        {db_size_label}");
    println!();
    println!("Events:         {}", stats.total_events);
    println!("Sessions:       {}", stats.total_sessions);
    println!("Turns:          {}", stats.total_turns);
    println!(
        "  Classified:   {} ({classified_pct}%)",
        stats.classified_turns
    );
    println!(
        "  Unclassified: {} ({unclassified_pct}%)",
        stats.unclassified_turns
    );

    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1_024;
    const MB: u64 = 1_024 * KB;
    const GB: u64 = 1_024 * MB;

    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_bytes_under_kb() {
        assert_eq!(format_bytes(512), "512 B");
    }

    #[test]
    fn test_format_bytes_kb() {
        assert_eq!(format_bytes(2_048), "2.0 KB");
    }

    #[test]
    fn test_format_bytes_mb() {
        assert_eq!(format_bytes(2 * 1_024 * 1_024), "2.0 MB");
    }

    #[tokio::test]
    async fn test_status_run_json_fresh_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().to_path_buf();
        run(&data_dir, true).await.expect("status json");
    }

    #[tokio::test]
    async fn test_status_run_tabular_fresh_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().to_path_buf();
        run(&data_dir, false).await.expect("status tabular");
    }
}
