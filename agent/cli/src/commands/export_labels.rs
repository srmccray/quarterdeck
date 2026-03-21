use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;
use serde::Serialize;

/// Output format for `export-labels`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportFormat {
    Json,
    Csv,
}

impl std::str::FromStr for ExportFormat {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "json" => Ok(ExportFormat::Json),
            "csv" => Ok(ExportFormat::Csv),
            other => Err(anyhow::anyhow!(
                "unknown format {:?} — expected 'json' or 'csv'",
                other
            )),
        }
    }
}

/// Serialisable shape used for both JSON and CSV output.
///
/// Field names match the spec exactly so that downstream consumers (pandas,
/// jq, etc.) can rely on stable column names.
#[derive(Debug, Serialize)]
struct ExportRecord {
    turn_id: String,
    session_id: String,
    turn_ordinal: i64,
    heuristic_category: String,
    heuristic_confidence: f64,
    /// SHA256 hash of the classifier config that produced this label.
    heuristic_classifier_version: Option<String>,
    human_category: Option<String>,
    human_notes: Option<String>,
    /// `true` / `false` / `null` serialised as bool for JSON; as
    /// `"true"` / `"false"` / `""` for CSV (CSV has no null concept).
    agreement: Option<bool>,
    /// AI-generated category slug, if one exists (method='ai').
    ai_category: Option<String>,
    /// Notes attached to the AI classification.
    ai_notes: Option<String>,
    /// `true` / `false` / `null` — whether ai category matches heuristic.
    ai_agreement: Option<bool>,
    write_ratio: f32,
    read_ratio: f32,
    bash_ratio: f32,
    total_tool_calls: u32,
    /// JSON array string, e.g. `["High write ratio (0.80)"]`.
    evidence: String,
}

/// Run the `export-labels` command.
///
/// Writes classification comparison data to stdout in JSON or CSV format.
/// Each row contains the heuristic classification, the human correction (if
/// any), key tool-stat signals, and evidence strings.
pub async fn run(
    data_dir: &Path,
    format: ExportFormat,
    session_id: Option<String>,
    reviewed_only: bool,
) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    let acc = agent.store().lock().await;

    let rows = acc
        .store()
        .export_classification_comparison(session_id.as_deref(), reviewed_only)
        .await?;

    let records: Vec<ExportRecord> = rows
        .into_iter()
        .map(|r| ExportRecord {
            turn_id: r.turn_id,
            session_id: r.session_id,
            turn_ordinal: r.turn_ordinal,
            heuristic_category: r.heuristic_category,
            heuristic_confidence: r.heuristic_confidence,
            heuristic_classifier_version: r.heuristic_classifier_version,
            human_category: r.human_category,
            human_notes: r.human_notes,
            agreement: r.agreement,
            ai_category: r.ai_category,
            ai_notes: r.ai_notes,
            ai_agreement: r.ai_agreement,
            write_ratio: r.write_ratio,
            read_ratio: r.read_ratio,
            bash_ratio: r.bash_ratio,
            total_tool_calls: r.total_tool_calls,
            evidence: r.evidence,
        })
        .collect();

    match format {
        ExportFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&records)?);
        }
        ExportFormat::Csv => {
            let mut wtr = csv::Writer::from_writer(std::io::stdout());
            for record in &records {
                wtr.serialize(record)?;
            }
            wtr.flush()?;
        }
    }

    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use quarterdeck_core::store::Store;
    use quarterdeck_core::types::ToolStats;
    use chrono::Utc;

    async fn make_store_with_data() -> (Store, String, String) {
        let store = Store::new_in_memory().await.expect("in-memory store");

        let session_id = store
            .upsert_session(
                "sess-export",
                "claude-code",
                Some(Utc::now()),
                None,
                Some("main"),
                Some("/tmp/project"),
                0,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("upsert session");

        let turn_id = store
            .upsert_turn(
                &session_id,
                1,
                Utc::now(),
                None,
                None,
                5,
                &ToolStats {
                    total_tool_calls: 5,
                    write_ratio: 0.8,
                    read_ratio: 0.2,
                    bash_ratio: 0.0,
                    ..ToolStats::default()
                },
                None,
                None,
            )
            .await
            .expect("upsert turn");

        store
            .upsert_classification(
                &turn_id,
                "generation",
                0.82,
                "heuristic",
                None,
                None,
                &["High write ratio (0.80)".to_string()],
                None,
                None,
            )
            .await
            .expect("heuristic classification");

        (store, session_id, turn_id)
    }

    #[tokio::test]
    async fn test_export_returns_heuristic_only_turn_without_review() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1, "one turn should be exported");
        let row = &rows[0];
        assert_eq!(row.turn_id, turn_id);
        assert_eq!(row.heuristic_category, "generation");
        assert!((row.heuristic_confidence - 0.82).abs() < 1e-9);
        assert!(row.human_category.is_none(), "no human classification yet");
        assert!(row.agreement.is_none(), "no agreement when not reviewed");
    }

    #[tokio::test]
    async fn test_export_reviewed_only_excludes_unreviewed_turns() {
        let (store, _session_id, _turn_id) = make_store_with_data().await;

        let rows = store
            .export_classification_comparison(None, true)
            .await
            .expect("export reviewed_only");

        assert_eq!(rows.len(), 0, "reviewed_only=true should exclude unreviewed turn");
    }

    #[tokio::test]
    async fn test_export_with_human_classification_sets_agreement() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        // Add a human classification that agrees with the heuristic.
        store
            .upsert_classification(
                &turn_id,
                "generation",
                1.0,
                "human",
                None,
                None,
                &[],
                Some("Confirmed: clearly a generation turn"),
                None,
            )
            .await
            .expect("human classification");

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.human_category.as_deref(), Some("generation"));
        assert_eq!(row.agreement, Some(true), "categories match — agreement should be true");
        assert_eq!(
            row.human_notes.as_deref(),
            Some("Confirmed: clearly a generation turn")
        );
    }

    #[tokio::test]
    async fn test_export_with_disagreeing_human_classification_sets_agreement_false() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        store
            .upsert_classification(
                &turn_id,
                "iteration",
                1.0,
                "human",
                None,
                None,
                &[],
                Some("Actually an iteration turn"),
                None,
            )
            .await
            .expect("human correction");

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].agreement,
            Some(false),
            "heuristic=generation, human=iteration — should disagree"
        );
    }

    #[tokio::test]
    async fn test_export_session_filter_returns_only_matching_turns() {
        let (store, session_id, _turn_id) = make_store_with_data().await;

        // Add a second session with its own turn.
        let other_session_id = store
            .upsert_session(
                "sess-other",
                "claude-code",
                Some(Utc::now()),
                None,
                None,
                None,
                0,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("other session");

        let other_turn_id = store
            .upsert_turn(
                &other_session_id,
                1,
                Utc::now(),
                None,
                None,
                2,
                &ToolStats::default(),
                None,
                None,
            )
            .await
            .expect("other turn");

        store
            .upsert_classification(
                &other_turn_id,
                "exploration",
                0.75,
                "heuristic",
                None,
                None,
                &[],
                None,
                None,
            )
            .await
            .expect("other classification");

        // Filter to the first session only.
        let rows = store
            .export_classification_comparison(Some(&session_id), false)
            .await
            .expect("export with session filter");

        assert_eq!(rows.len(), 1, "only one turn belongs to the filtered session");
        assert_eq!(rows[0].session_id, session_id);
    }

    #[tokio::test]
    async fn test_export_empty_store_returns_empty_vec() {
        let store = Store::new_in_memory().await.expect("in-memory store");

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export on empty store");

        assert!(rows.is_empty(), "empty store should produce zero rows");
    }

    #[tokio::test]
    async fn test_export_format_from_str_json() {
        let fmt: ExportFormat = "json".parse().expect("parse json");
        assert_eq!(fmt, ExportFormat::Json);
    }

    #[tokio::test]
    async fn test_export_format_from_str_csv() {
        let fmt: ExportFormat = "csv".parse().expect("parse csv");
        assert_eq!(fmt, ExportFormat::Csv);
    }

    #[tokio::test]
    async fn test_export_format_from_str_invalid_returns_error() {
        let result: Result<ExportFormat> = "xml".parse();
        assert!(result.is_err(), "unknown format should error");
    }

    #[tokio::test]
    async fn test_export_labels_command_json_empty_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run(tmp.path(), ExportFormat::Json, None, false)
            .await
            .expect("export-labels json empty store");
    }

    #[tokio::test]
    async fn test_export_labels_command_csv_empty_store() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run(tmp.path(), ExportFormat::Csv, None, false)
            .await
            .expect("export-labels csv empty store");
    }

    #[tokio::test]
    async fn test_export_with_ai_classification_sets_ai_agreement() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        // Add an AI classification that agrees with the heuristic.
        store
            .upsert_classification(
                &turn_id,
                "generation",
                1.0,
                "ai",
                None,
                None,
                &[],
                Some("AI confirmed: generation turn"),
                None,
            )
            .await
            .expect("ai classification");

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.ai_category.as_deref(), Some("generation"));
        assert_eq!(
            row.ai_agreement,
            Some(true),
            "ai and heuristic agree — ai_agreement should be true"
        );
        assert_eq!(
            row.ai_notes.as_deref(),
            Some("AI confirmed: generation turn")
        );
    }

    #[tokio::test]
    async fn test_export_with_disagreeing_ai_classification_sets_ai_agreement_false() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        // Add an AI classification that disagrees with the heuristic.
        store
            .upsert_classification(
                &turn_id,
                "debugging",
                1.0,
                "ai",
                None,
                None,
                &[],
                None,
                None,
            )
            .await
            .expect("ai classification disagreement");

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].ai_agreement,
            Some(false),
            "heuristic=generation, ai=debugging — ai_agreement should be false"
        );
    }

    #[tokio::test]
    async fn test_export_without_ai_classification_has_null_ai_fields() {
        let (store, _session_id, turn_id) = make_store_with_data().await;

        let rows = store
            .export_classification_comparison(None, false)
            .await
            .expect("export");

        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert!(row.ai_category.is_none(), "ai_category should be None when not set");
        assert!(row.ai_notes.is_none(), "ai_notes should be None when not set");
        assert!(row.ai_agreement.is_none(), "ai_agreement should be None when no ai classification");
        // Unused variable warning suppression
        let _ = turn_id;
    }
}
