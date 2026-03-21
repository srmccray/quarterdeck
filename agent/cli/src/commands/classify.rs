use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;
use quarterdeck_core::classifier;
use quarterdeck_core::classifier_config::{load_config, ClassifierConfig};
use serde_json::json;

/// Run the `classify` command.
///
/// Re-runs the heuristic classifier against turns that are not yet classified
/// (default) or against all turns when `reclassify` is true.  Prints a summary
/// of the results.
///
/// `classifier_config_path`: optional path to a TOML [`ClassifierConfig`] file.
/// `None` uses built-in defaults.  An invalid or missing file is a hard error.
pub async fn run(
    data_dir: &Path,
    reclassify: bool,
    dry_run: bool,
    json: bool,
    classifier_config_path: Option<&Path>,
) -> Result<()> {
    let config: ClassifierConfig = load_config(classifier_config_path)?;

    if !json {
        match classifier_config_path {
            Some(p) => eprintln!("Using classifier config: {}", p.display()),
            None => eprintln!("Using default classifier config"),
        }
        eprintln!("Classifier version: {}", &config.version[..config.version.len().min(12)]);
    }

    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    let acc = agent.store().lock().await;

    // Fetch all turns (no filter — we apply the reclassify logic below).
    // 10 000 is an intentionally large ceiling; Phase 1 won't approach it.
    let turns = acc.store().list_turns(10_000, 0, None, None).await?;

    let total = turns.len();
    let mut processed = 0usize;
    let mut classified = 0usize;
    let mut reclassified = 0usize;
    let mut unchanged = 0usize;
    let mut category_counts: HashMap<String, usize> = HashMap::new();

    // Per-turn results for verbose output.
    struct TurnResult {
        ordinal: i64,
        category: String,
        confidence: f32,
        was_unchanged: bool,
    }
    let mut results: Vec<TurnResult> = Vec::with_capacity(total);

    for turn in &turns {
        // Check if the turn already has a heuristic classification.
        let existing = acc.store().get_classification_for_turn(&turn.id).await?;
        let already_classified =
            existing.as_ref().map(|c| c.method == "heuristic").unwrap_or(false);

        if already_classified && !reclassify {
            // Leave this turn alone; still count it.
            let cat = existing.unwrap().category_id;
            *category_counts.entry(cat.clone()).or_insert(0) += 1;
            classified += 1;
            unchanged += 1;
            results.push(TurnResult {
                ordinal: turn.ordinal,
                category: cat,
                confidence: 0.0, // not recalculated
                was_unchanged: true,
            });
            continue;
        }

        processed += 1;
        let result = classifier::classify_with_config(&turn.tool_stats, &config);

        if !dry_run {
            let evidence_vec = vec![result.evidence.clone()];
            acc.store()
                .upsert_classification(
                    &turn.id,
                    &result.category,
                    result.confidence as f64,
                    &result.method,
                    result.runner_up_category.as_deref(),
                    result.runner_up_confidence.map(|c| c as f64),
                    &evidence_vec,
                    None,
                    Some(&config.version),
                )
                .await?;
        }

        if already_classified {
            reclassified += 1;
        }
        if result.category != "unclassified" {
            classified += 1;
        }

        *category_counts.entry(result.category.clone()).or_insert(0) += 1;
        results.push(TurnResult {
            ordinal: turn.ordinal,
            category: result.category,
            confidence: result.confidence,
            was_unchanged: false,
        });
    }

    let unclassified_count = category_counts.get("unclassified").copied().unwrap_or(0);

    if json {
        let cat_array: Vec<_> = {
            let mut pairs: Vec<(&String, &usize)> = category_counts.iter().collect();
            pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            pairs
                .into_iter()
                .map(|(cat, count)| json!({"category": cat, "count": count}))
                .collect()
        };
        let obj = json!({
            "classifier_version": &config.version,
            "total": total,
            "processed": processed,
            "classified": classified,
            "unclassified": unclassified_count,
            "reclassified": reclassified,
            "unchanged": unchanged,
            "dry_run": dry_run,
            "categories": cat_array,
        });
        println!("{}", serde_json::to_string_pretty(&obj)?);
        return Ok(());
    }

    // Tabular output: per-turn lines then summary.
    if dry_run {
        println!("(dry run — no changes will be written)\n");
    }

    println!("Classifying {total} turns...");
    for r in &results {
        if r.was_unchanged {
            println!(
                "  Turn #{:3}: {} (unchanged)",
                r.ordinal, r.category
            );
        } else {
            println!(
                "  Turn #{:3}: {} ({:.2})",
                r.ordinal, r.category, r.confidence
            );
        }
    }

    println!();
    println!("Summary:");
    println!("  {total} turns processed");
    println!("  {classified} classified");
    println!("  {unclassified_count} unclassified (below 0.60 threshold)");
    if reclassify {
        println!("  {reclassified} reclassified");
    } else {
        println!("  0 reclassified (use --reclassify to override existing)");
    }

    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_classify_empty_store_exits_cleanly() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run(tmp.path(), false, false, false, None)
            .await
            .expect("classify on empty store");
    }

    #[tokio::test]
    async fn test_classify_dry_run_does_not_persist() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Two runs: dry_run=true should not cause the second run to see
        // "already classified" turns.
        run(tmp.path(), false, true, false, None)
            .await
            .expect("dry run 1");
        run(tmp.path(), false, true, false, None)
            .await
            .expect("dry run 2");
    }

    #[tokio::test]
    async fn test_classify_json_output_empty_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run(tmp.path(), false, false, true, None)
            .await
            .expect("classify json");
    }

    /// classify command accepts a valid TOML config file and runs without error.
    #[tokio::test]
    async fn test_classify_with_valid_config_file_runs_cleanly() {
        use std::io::Write;
        let data_tmp = tempfile::tempdir().expect("data tempdir");
        let mut config_file = tempfile::NamedTempFile::new().expect("config tempfile");
        let toml_str = toml::to_string_pretty(
            &quarterdeck_core::classifier_config::ClassifierConfig::default(),
        )
        .expect("serialize default config");
        write!(config_file, "{toml_str}").expect("write config");

        run(data_tmp.path(), false, false, false, Some(config_file.path()))
            .await
            .expect("classify with valid config file");
    }

    /// classify command returns an error when the config file does not exist.
    #[tokio::test]
    async fn test_classify_with_nonexistent_config_returns_error() {
        let data_tmp = tempfile::tempdir().expect("data tempdir");
        let bad_path = std::path::Path::new("/nonexistent/classifier.toml");
        let result = run(data_tmp.path(), false, false, false, Some(bad_path)).await;
        assert!(
            result.is_err(),
            "classify with nonexistent config must return an error"
        );
    }
}
