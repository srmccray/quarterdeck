use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;
use quarterdeck_core::classifier_config::load_config;
use serde_json::json;

/// Run the `accuracy` command.
///
/// Shows classifier accuracy by version, comparing heuristic labels against
/// human and AI ground truth labels.
pub async fn run(data_dir: &Path, json_output: bool, version: Option<&str>) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    let acc = agent.store().lock().await;

    let versions = acc.store().accuracy_by_version().await?;

    if versions.is_empty() {
        if json_output {
            println!("{}", serde_json::to_string_pretty(&json!({
                "versions": [],
                "message": "No ground truth labels found. Use 'quarterdeck ui' to add human labels or '/ai-label' for AI labels."
            }))?);
        } else {
            eprintln!("No ground truth labels found.");
            eprintln!("Add human labels via 'quarterdeck ui' or AI labels via '/ai-label' first.");
        }
        return Ok(());
    }

    // Get the current active config version for highlighting
    let current_config = load_config(None)?;
    let current_version_short = &current_config.version[..12.min(current_config.version.len())];

    if json_output {
        let mut version_objs: Vec<serde_json::Value> = Vec::new();

        for v in &versions {
            let short = &v.classifier_version[..12.min(v.classifier_version.len())];
            let is_active = v.classifier_version == current_config.version
                || v.classifier_version == "unknown" && current_config.version.is_empty();

            let mut obj = json!({
                "classifier_version": v.classifier_version,
                "classifier_version_short": short,
                "is_active": is_active,
                "total_turns": v.total_turns,
                "agreement_count": v.agreement_count,
                "agreement_rate": (v.agreement_rate * 1000.0).round() / 1000.0,
                "avg_confidence": (v.avg_confidence * 1000.0).round() / 1000.0,
            });

            // Include confusion matrix if specific version requested
            if version.is_some_and(|req| req == v.classifier_version || req == short) {
                let matrix = acc
                    .store()
                    .confusion_matrix_by_version(&v.classifier_version)
                    .await?;
                let matrix_arr: Vec<serde_json::Value> = matrix
                    .iter()
                    .map(|e| {
                        json!({
                            "predicted": e.predicted,
                            "actual": e.actual,
                            "count": e.count,
                        })
                    })
                    .collect();
                obj.as_object_mut()
                    .unwrap()
                    .insert("confusion_matrix".to_string(), json!(matrix_arr));
            }

            version_objs.push(obj);
        }

        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "active_version": current_config.version,
                "active_version_short": current_version_short,
                "versions": version_objs,
            }))?
        );
        return Ok(());
    }

    // Human-readable output
    println!("Classifier Accuracy by Version\n");
    println!("Active version: {current_version_short}\n");
    println!(
        "{:<14} {:>6} {:>6} {:>10} {:>10}",
        "VERSION", "TURNS", "AGREE", "RATE", "AVG CONF"
    );
    println!("{}", "-".repeat(50));

    for v in &versions {
        let short = &v.classifier_version[..12.min(v.classifier_version.len())];
        let is_active = v.classifier_version == current_config.version;
        let marker = if is_active { " *" } else { "" };

        println!(
            "{:<14} {:>6} {:>6} {:>9.1}% {:>9.1}%{}",
            short,
            v.total_turns,
            v.agreement_count,
            v.agreement_rate * 100.0,
            v.avg_confidence * 100.0,
            marker,
        );
    }

    println!("\n* = active version");

    // If a specific version was requested, show its confusion matrix
    if let Some(req_version) = version {
        let full_version = versions
            .iter()
            .find(|v| {
                v.classifier_version == req_version
                    || v.classifier_version.starts_with(req_version)
            })
            .map(|v| v.classifier_version.clone());

        if let Some(fv) = full_version {
            let matrix = acc.store().confusion_matrix_by_version(&fv).await?;
            if !matrix.is_empty() {
                let short = &fv[..12.min(fv.len())];
                println!("\nConfusion Matrix for {short}:\n");
                println!("{:<20} {:<20} {:>6}", "PREDICTED", "ACTUAL", "COUNT");
                println!("{}", "-".repeat(48));
                for e in &matrix {
                    let marker = if e.predicted != e.actual { " <-" } else { "" };
                    println!(
                        "{:<20} {:<20} {:>6}{}",
                        e.predicted, e.actual, e.count, marker
                    );
                }
                println!("\n<- = misclassification");
            }
        } else {
            eprintln!("Version '{req_version}' not found in classification history.");
        }
    }

    Ok(())
}
