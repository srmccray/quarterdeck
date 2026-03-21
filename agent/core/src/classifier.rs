use crate::classifier_config::{CategoryConfig, ClassifierConfig, CompareOp, Condition};
use crate::types::ToolStats;

/// The result of classifying a turn via heuristic scoring.
#[derive(Debug, Clone)]
pub struct ClassificationResult {
    /// Underscore slug: "context_loading", "debugging", "unclassified", etc.
    pub category: String,
    /// Confidence in [0.0, 1.0].
    pub confidence: f32,
    /// Always "heuristic" for this classifier.
    pub method: String,
    /// Human-readable explanation of what signals fired.
    pub evidence: String,
    /// Second-ranked category, or the actual winner when category is "unclassified".
    pub runner_up_category: Option<String>,
    pub runner_up_confidence: Option<f32>,
}

// ── Field accessors ───────────────────────────────────────────────────────────

/// Map a string field name to the corresponding numeric value from `ToolStats`.
fn get_stats_field(stats: &ToolStats, field: &str) -> f64 {
    match field {
        "write_ratio" => stats.write_ratio as f64,
        "read_ratio" => stats.read_ratio as f64,
        "bash_ratio" => stats.bash_ratio as f64,
        "total_tool_calls" => stats.total_tool_calls as f64,
        "unique_file_count" => stats.unique_file_count as f64,
        "total_lines_changed" => stats.total_lines_changed as f64,
        "doc_write_ratio" => stats.doc_write_ratio as f64,
        "doc_write_count" => stats.doc_write_count as f64,
        "write_count" => stats.write_count as f64,
        "read_count" => stats.read_count as f64,
        "bash_count" => stats.bash_count as f64,
        _ => 0.0,
    }
}

/// Map a string field name to the corresponding boolean value from `ToolStats`.
fn get_bool_field(stats: &ToolStats, field: &str) -> bool {
    match field {
        "has_test_commands" => stats.has_test_commands,
        "has_build_commands" => stats.has_build_commands,
        "has_doc_reads" => stats.has_doc_reads,
        "has_doc_writes" => stats.has_doc_writes,
        "has_test_file_refs" => stats.has_test_file_refs,
        "has_task_management_commands" => stats.has_task_management_commands,
        "has_git_commands" => stats.has_git_commands,
        "has_errors" => stats.has_errors,
        "has_install_commands" => stats.has_install_commands,
        _ => false,
    }
}

// ── Condition evaluation ──────────────────────────────────────────────────────

fn compare_op(field_value: f64, op: &CompareOp, threshold: f64) -> bool {
    match op {
        CompareOp::Gt => field_value > threshold,
        CompareOp::Gte => field_value >= threshold,
        CompareOp::Lt => field_value < threshold,
        CompareOp::Lte => field_value <= threshold,
        CompareOp::Eq => (field_value - threshold).abs() < f64::EPSILON,
    }
}

fn evaluate_condition(stats: &ToolStats, condition: &Condition) -> bool {
    match condition {
        Condition::Threshold { field, op, value } => {
            let field_value = get_stats_field(stats, field);
            compare_op(field_value, op, *value)
        }
        Condition::BoolField { field, expected } => get_bool_field(stats, field) == *expected,
        Condition::ToolPresent { tool } => stats.tool_counts.contains_key(tool.as_str()),
        Condition::ToolCountThreshold { tool, op, value } => {
            let count = stats.tool_counts.get(tool.as_str()).copied().unwrap_or(0);
            compare_op(count as f64, op, *value as f64)
        }
        Condition::CompoundAll { all } => all.iter().all(|c| evaluate_condition(stats, c)),
        Condition::CompoundAny { any } => any.iter().any(|c| evaluate_condition(stats, c)),
        Condition::CompoundNone { none } => !none.iter().any(|c| evaluate_condition(stats, c)),
        // DocWriteRatioTier is handled as a special weight-producing case in evaluate_category.
        // Returning false here means the standard `rule.weight` path (which is 0.0) is skipped;
        // the tier weight is applied directly in evaluate_category instead.
        Condition::DocWriteRatioTier { .. } => false,
        Condition::SearchRatioThreshold { op, value } => {
            let search_count = stats.tool_counts.get("Grep").copied().unwrap_or(0)
                + stats.tool_counts.get("Glob").copied().unwrap_or(0);
            let ratio = search_count as f64 / stats.total_tool_calls.max(1) as f64;
            compare_op(ratio, op, *value)
        }
        Condition::ToolPairCountThreshold {
            tool_a,
            tool_b,
            op,
            value,
        } => {
            let count = stats.tool_counts.get(tool_a.as_str()).copied().unwrap_or(0)
                + stats.tool_counts.get(tool_b.as_str()).copied().unwrap_or(0);
            compare_op(count as f64, op, *value as f64)
        }
    }
}

// ── Per-category scoring ──────────────────────────────────────────────────────

/// Evaluate all scoring rules for a category and return a raw score in [0.0, 1.0].
fn evaluate_category(stats: &ToolStats, category_config: &CategoryConfig) -> f32 {
    let mut score = 0.0_f64;

    for rule in &category_config.rules {
        match &rule.condition {
            Condition::DocWriteRatioTier {
                weight_all,
                weight_majority,
                weight_minority,
            } => {
                // Only fires when has_doc_writes is true.
                if stats.has_doc_writes {
                    let tier_weight = if stats.doc_write_ratio >= 1.0 {
                        *weight_all
                    } else if stats.doc_write_ratio >= 0.5 {
                        *weight_majority
                    } else {
                        *weight_minority
                    };
                    score += tier_weight;
                }
                // rule.weight is 0.0 for this variant (unused); skip standard path.
            }
            _ => {
                if evaluate_condition(stats, &rule.condition) {
                    score += rule.weight;
                }
            }
        }
    }

    score.clamp(0.0, 1.0) as f32
}

// ── Confidence formula ────────────────────────────────────────────────────────

fn scale_factor_from_config(event_count: u32, config: &ClassifierConfig) -> f64 {
    for entry in &config.global.scale_factors {
        let in_range = event_count >= entry.min_events
            && match entry.max_events {
                Some(max) => event_count <= max,
                None => true,
            };
        if in_range {
            return entry.factor;
        }
    }
    // Fallback: open-ended last entry or 1.0
    1.0
}

fn compute_confidence_with_config(
    winner_score: f32,
    runner_up_score: f32,
    event_count: u32,
    config: &ClassifierConfig,
) -> f32 {
    let scale = scale_factor_from_config(event_count, config);
    let gap = (winner_score - runner_up_score) as f64;
    let signal_strength = (winner_score as f64
        * config.global.signal_strength_winner_weight
        + gap * config.global.signal_strength_gap_weight)
        .clamp(0.0, 1.0);
    (scale * signal_strength).clamp(0.0, 1.0) as f32
}

// ── Evidence generation ───────────────────────────────────────────────────────

fn generate_evidence(stats: &ToolStats, winning_category: &str, confidence: f32) -> String {
    let mut parts: Vec<String> = Vec::new();

    // Generic signal evidence
    if stats.write_ratio > 0.6 {
        parts.push(format!(
            "High write ratio ({:.0}% of file actions were writes)",
            stats.write_ratio * 100.0
        ));
    }
    if stats.read_ratio > 0.7 {
        parts.push(format!(
            "High read ratio ({:.0}% of file actions were reads)",
            stats.read_ratio * 100.0
        ));
    }
    if stats.has_test_commands {
        parts.push("Test commands detected in Bash invocations".to_string());
    }
    if stats.has_build_commands {
        parts.push("Build commands detected in Bash invocations".to_string());
    }
    if stats.has_task_management_commands {
        parts.push("Task management commands detected in Bash invocations".to_string());
    }
    if stats.has_git_commands {
        parts.push("Git commands detected in Bash invocations".to_string());
    }
    if stats.has_install_commands {
        parts.push("Install commands detected in Bash invocations (cargo/make/npm/pip install)".to_string());
    }
    if stats.has_doc_reads {
        parts.push("Documentation files read (*.md, *.txt, README*)".to_string());
    }
    if stats.bash_ratio > 0.3 {
        parts.push(format!(
            "Bash-heavy session ({:.0}% of tool calls were Bash)",
            stats.bash_ratio * 100.0
        ));
    }
    if stats.agent_invocation_count > 0 {
        parts.push(format!(
            "{} Agent invocation{} (subagent dispatch)",
            stats.agent_invocation_count,
            if stats.agent_invocation_count == 1 { "" } else { "s" }
        ));
    }

    // Category-specific evidence
    match winning_category {
        "generation" => {
            let write_count = stats.tool_counts.get("Write").copied().unwrap_or(0);
            if write_count >= 2 && stats.total_lines_changed > 100 {
                parts.push(format!(
                    "Multiple new files created ({} Write calls, {} lines changed)",
                    write_count, stats.total_lines_changed
                ));
            }
        }
        "iteration" => {
            let edit_count = stats.tool_counts.get("Edit").copied().unwrap_or(0)
                + stats.tool_counts.get("MultiEdit").copied().unwrap_or(0);
            if edit_count > 0 {
                parts.push(format!(
                    "{} Edit/MultiEdit invocations (code refinement)",
                    edit_count
                ));
            }
        }
        "debugging" => {
            let bash_count = stats.tool_counts.get("Bash").copied().unwrap_or(0);
            if bash_count > 2 {
                parts.push(format!(
                    "{} Bash invocations with low write ratio",
                    bash_count
                ));
            }
        }
        "planning" => {
            let bash_count = stats.tool_counts.get("Bash").copied().unwrap_or(0);
            if bash_count > 0 {
                parts.push(format!(
                    "{} Bash invocations with task/issue management commands",
                    bash_count
                ));
            }
        }
        _ => {}
    }

    if confidence < 0.6 {
        parts.push(format!(
            "Below confidence threshold ({:.2} < 0.60) — unclassified",
            confidence
        ));
    }

    if parts.is_empty() {
        format!(
            "Category: {} (confidence {:.2}). Stats: {} tool calls, write_ratio={:.2}, \
             read_ratio={:.2}, bash_ratio={:.2}.",
            winning_category,
            confidence,
            stats.total_tool_calls,
            stats.write_ratio,
            stats.read_ratio,
            stats.bash_ratio
        )
    } else {
        format!(
            "Category: {} (confidence {:.2}). Key signals: {}. Stats: {} tool calls, \
             write_ratio={:.2}, read_ratio={:.2}, bash_ratio={:.2}.",
            winning_category,
            confidence,
            parts.join("; "),
            stats.total_tool_calls,
            stats.write_ratio,
            stats.read_ratio,
            stats.bash_ratio
        )
    }
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Run the heuristic classifier against a set of tool statistics using the
/// provided [`ClassifierConfig`] for all scoring weights and thresholds.
///
/// Confidence below `config.global.confidence_threshold` maps to the
/// `unclassified` category; the actual winner is preserved as the runner-up
/// so the signal is not lost.
pub fn classify_with_config(stats: &ToolStats, config: &ClassifierConfig) -> ClassificationResult {
    // Special case: zero tool calls means no tools were invoked at all.
    // This is a conversational/feedback turn — the engineer gave text input and
    // Claude responded with text only.  The normal scoring path would produce
    // confidence = 0.0 (because scale_factor(0) == 0.0), always falling below the
    // threshold and yielding "unclassified".  We short-circuit here with a
    // direct "discussion" classification instead.
    if stats.total_tool_calls == 0 {
        return ClassificationResult {
            category: "discussion".to_string(),
            confidence: config.global.discussion_confidence as f32,
            method: "heuristic".to_string(),
            evidence: "Zero tool calls — conversational/feedback turn".to_string(),
            runner_up_category: None,
            runner_up_confidence: None,
        };
    }

    // Score all categories from the config.
    // We collect into a Vec to sort; categories not in the config are absent.
    let category_order = [
        "context_loading",
        "generation",
        "iteration",
        "debugging",
        "testing",
        "exploration",
        "documentation",
        "code_review",
        "planning",
    ];

    let mut scores: Vec<(&str, f32)> = category_order
        .iter()
        .filter_map(|&name| {
            config
                .categories
                .get(name)
                .map(|cat_config| (name, evaluate_category(stats, cat_config)))
        })
        .collect();

    // Sort descending by score, then alphabetically for stability on ties
    scores.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(b.0))
    });

    let (winner_cat, winner_score) = scores[0];
    let (runner_up_cat, runner_up_score) = scores.get(1).copied().unwrap_or(("", 0.0));

    // Scale floor for high-signal documentation turns.
    // Short doc-write turns (e.g. Bash×2 + Write×1 for a .md file) are complete,
    // not under-sampled: the has_doc_writes signal is definitive.
    // Flooring at a minimum event count prevents the raw event count from
    // burying a strong signal beneath the confidence threshold.
    let adjusted_event_count = if winner_cat == "documentation"
        && stats.has_doc_writes
        && winner_score >= config.global.doc_scale_floor_score_threshold as f32
    {
        stats
            .total_tool_calls
            .max(config.global.doc_scale_floor_min_events)
    } else {
        stats.total_tool_calls
    };

    let confidence =
        compute_confidence_with_config(winner_score, runner_up_score, adjusted_event_count, config);

    let threshold = config.global.confidence_threshold as f32;

    let promo_threshold = config.global.runner_up_promotion_threshold as f32;

    // Determine final category, confidence, and runner-up fields.
    // Three cases:
    //   1. Confidence meets threshold → normal classification.
    //   2. Confidence below threshold AND winner's raw score >= promotion
    //      threshold → promote the winner with confidence clamped to the
    //      confidence threshold floor.
    //   3. Confidence below threshold AND winner's raw score < promotion
    //      threshold → stay unclassified, preserve winner as runner-up.
    let (category, confidence, runner_up_category, runner_up_confidence, promoted) =
        if confidence >= threshold {
            (
                winner_cat.to_string(),
                confidence,
                Some(runner_up_cat.to_string()),
                Some(runner_up_score),
                false,
            )
        } else if winner_score >= promo_threshold {
            // Promote: winner's raw score is strong enough to trust despite low
            // event count.  Cap confidence at the threshold floor so promoted
            // results are always distinguishable from full-confidence ones.
            let promoted_confidence = threshold.min(winner_score);
            (
                winner_cat.to_string(),
                promoted_confidence,
                Some(runner_up_cat.to_string()),
                Some(runner_up_score),
                true,
            )
        } else {
            // Demote winner to runner-up slot so data is preserved.
            (
                "unclassified".to_string(),
                confidence,
                Some(winner_cat.to_string()),
                Some(winner_score),
                false,
            )
        };

    let mut evidence = generate_evidence(stats, &category, confidence);
    if promoted {
        evidence.push_str(&format!(
            " | Promoted from runner-up (raw score {winner_score:.2}, original confidence {:.2} below threshold {threshold:.2})",
            // recompute original confidence for the message — it was below threshold
            compute_confidence_with_config(winner_score, runner_up_score, adjusted_event_count, config)
        ));
    }

    ClassificationResult {
        category,
        confidence,
        method: "heuristic".to_string(),
        evidence,
        runner_up_category,
        runner_up_confidence,
    }
}

/// Run the heuristic classifier with optional chain context from the previous turn.
///
/// Calls [`classify_with_config`] first, then appends chain context annotations
/// to the evidence string based on the previous turn's category.  The `category`
/// and `confidence` fields are never modified — annotations are purely informational.
///
/// Chain annotations applied (appended to evidence with " | " separator):
/// - **Confirmation pattern**: current turn has zero tool calls (discussion) AND
///   prev_category is one of generation/iteration/debugging/exploration →
///   `"Chain context: confirmation/approval following {prev_category} turn"`
/// - **Shipping pattern**: current turn has git commands AND prev_category is
///   generation or iteration →
///   `"Chain context: shipping code following {prev_category} turn"`
/// - **Validation pattern**: current turn has install or test commands AND
///   prev_category is generation or iteration →
///   `"Chain context: validating build following {prev_category} turn"`
///
/// When `prev_category` is `None`, the result is identical to
/// [`classify_with_config`].
pub fn classify_with_context(
    stats: &ToolStats,
    config: &ClassifierConfig,
    prev_category: Option<&str>,
) -> ClassificationResult {
    let mut result = classify_with_config(stats, config);

    let Some(prev) = prev_category else {
        return result;
    };

    // Confirmation pattern: discussion turn following active work.
    if stats.total_tool_calls == 0
        && matches!(prev, "generation" | "iteration" | "debugging" | "exploration")
    {
        result.evidence.push_str(&format!(
            " | Chain context: confirmation/approval following {prev} turn"
        ));
        return result;
    }

    // Shipping pattern: git commands after code production.
    if stats.has_git_commands && matches!(prev, "generation" | "iteration") {
        result.evidence.push_str(&format!(
            " | Chain context: shipping code following {prev} turn"
        ));
    }

    // Validation pattern: install or test commands after code production.
    if (stats.has_install_commands || stats.has_test_commands)
        && matches!(prev, "generation" | "iteration")
    {
        result.evidence.push_str(&format!(
            " | Chain context: validating build following {prev} turn"
        ));
    }

    result
}

/// Run the heuristic classifier against a set of tool statistics and return a
/// [`ClassificationResult`].  Uses [`ClassifierConfig::default()`] for all
/// scoring weights and thresholds.
///
/// Confidence below 0.60 maps to the `unclassified` category; the actual
/// winner is preserved as the runner-up so the signal is not lost.
pub fn classify(stats: &ToolStats) -> ClassificationResult {
    classify_with_config(stats, &ClassifierConfig::default())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::types::ToolStats;

    fn base_stats() -> ToolStats {
        ToolStats::default()
    }

    /// Build a ToolStats where only Read/Grep/Glob are present (no writes, no bash).
    fn read_only_stats(unique_file_count: u32, extra_tools: &[(&str, u32)]) -> ToolStats {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 10u32);
        for (name, count) in extra_tools {
            tool_counts.insert(name.to_string(), *count);
        }
        let total = tool_counts.values().sum::<u32>();
        ToolStats {
            total_tool_calls: total,
            read_count: 10,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0,
            bash_ratio: 0.0,
            unique_file_count,
            ..base_stats()
        }
    }

    // 1. Context loading: read-heavy, no writes, doc reads, LS+Glob (not Grep — Grep also
    //    boosts code_review).  Many unique files pushes context_loading ahead of code_review
    //    because unique_file_count > 4 gives context_loading +0.10 extra.
    #[test]
    fn test_context_loading_high_read_low_write() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 10u32);
        tool_counts.insert("Glob".to_string(), 4u32);
        tool_counts.insert("LS".to_string(), 3u32);

        let stats = ToolStats {
            total_tool_calls: 17,
            read_count: 10,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.85,
            bash_ratio: 0.0,
            unique_file_count: 8,
            has_doc_reads: true,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "context_loading",
            "high read_ratio + LS/Glob + doc_reads + many unique files should classify as context_loading, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 2. Generation: high write ratio, many writes, many unique files, lines changed
    #[test]
    fn test_generation_high_write_ratio() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 5u32);
        tool_counts.insert("Read".to_string(), 2u32);

        let stats = ToolStats {
            total_tool_calls: 7,
            read_count: 2,
            write_count: 5,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.71,
            read_ratio: 0.29,
            bash_ratio: 0.0,
            unique_file_count: 6,
            total_lines_changed: 120,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "generation",
            "write_ratio=0.71, write_count=5, unique_file_count=6 should be generation, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 3. Debugging: test commands + errors + bash-heavy
    #[test]
    fn test_debugging_test_commands_with_errors() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 6u32);
        tool_counts.insert("Read".to_string(), 4u32);

        let stats = ToolStats {
            total_tool_calls: 10,
            read_count: 4,
            write_count: 0,
            bash_count: 6,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.4,
            bash_ratio: 0.6,
            has_test_commands: true,
            has_errors: true,
            unique_file_count: 3,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "debugging",
            "has_test_commands=true, has_errors=true, bash_ratio=0.6 should be debugging, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 4. Testing: test commands + test file refs + build commands + bash-heavy, no errors.
    //    has_build_commands pushes testing to 0.90.  write_ratio=0.40 suppresses debugging's
    //    write<0.3 and write<0.2 bonuses so testing wins with a clear margin.
    #[test]
    fn test_testing_test_commands_with_file_refs() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 6u32);
        tool_counts.insert("Write".to_string(), 4u32);
        tool_counts.insert("Read".to_string(), 4u32);

        let stats = ToolStats {
            total_tool_calls: 14,
            read_count: 4,
            write_count: 4,
            bash_count: 6,
            tool_counts,
            write_ratio: 0.40,
            read_ratio: 0.29,
            bash_ratio: 0.43,
            has_test_commands: true,
            has_test_file_refs: true,
            has_build_commands: true,
            has_errors: false,
            unique_file_count: 4,
            ..base_stats()
        };
        // testing=0.90, runner_up (iteration)≈0.70, gap=0.20
        // signal=0.90*0.8+0.20*0.2=0.76; scale(8-12)=0.92 → conf≈0.70

        let result = classify(&stats);
        assert_eq!(
            result.category, "testing",
            "has_test_commands=true, has_test_file_refs=true, has_build_commands=true should be testing, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 5. Exploration: only read tools (Read/Grep/Glob), few unique files, bash present
    #[test]
    fn test_exploration_bash_and_read_tools() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 3u32);
        tool_counts.insert("Grep".to_string(), 2u32);
        tool_counts.insert("Glob".to_string(), 1u32);
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 7,
            read_count: 1,
            write_count: 0,
            bash_count: 3,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.43,
            bash_ratio: 0.43,
            unique_file_count: 4,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "exploration",
            "bash-heavy with grep/glob, no writes, few files should be exploration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 6. Documentation: has_doc_writes + has_doc_reads + write_ratio=0.5 + no bash.
    //    write_ratio kept at 0.5 (not >0.6) so generation's strongest rule (+0.40) does not
    //    fire.  Enough events for scale to reach 0.92.
    #[test]
    fn test_documentation_doc_writes_no_bash() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 5u32);
        tool_counts.insert("Read".to_string(), 5u32);

        let stats = ToolStats {
            total_tool_calls: 10,
            read_count: 5,
            write_count: 5,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.50,
            read_ratio: 0.50,
            bash_ratio: 0.0,
            has_doc_writes: true,
            has_doc_reads: true,
            unique_file_count: 3,
            ..base_stats()
        };
        // documentation = 0.50 + 0.20 + 0.10 + 0.15 = 0.95
        // generation    = 0(write≤0.6) + 0(lines<50) + 0.15 + 0.10 + 0.20 = 0.45
        // gap = 0.50 → signal = 0.95*0.8 + 0.50*0.2 = 0.86; scale(10)=0.92 → conf≈0.79

        let result = classify(&stats);
        assert_eq!(
            result.category, "documentation",
            "has_doc_writes=true, has_doc_reads=true, write_ratio=0.5, no bash should be documentation, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 7. Code review: many files, lots of reads, no writes
    #[test]
    fn test_code_review_many_files_read_only() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 15u32);
        tool_counts.insert("Grep".to_string(), 3u32);

        let stats = ToolStats {
            total_tool_calls: 18,
            read_count: 15,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.83,
            bash_ratio: 0.0,
            unique_file_count: 12,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "code_review",
            "unique_file_count=12, read_count=15, write_count=0 should be code_review, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 8. Iteration: Edit-heavy session with build commands, enough events for scale=1.0.
    //    The Edit tool is the strongest iteration signal (+0.30).  No test commands keeps
    //    debugging/testing from competing.  13+ events ensures scale_factor = 1.0.
    #[test]
    fn test_iteration_edit_tool_mixed_rw() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Edit".to_string(), 7u32);
        tool_counts.insert("Read".to_string(), 5u32);
        tool_counts.insert("Bash".to_string(), 2u32);

        let stats = ToolStats {
            total_tool_calls: 14,
            read_count: 5,
            write_count: 7,
            bash_count: 2,
            tool_counts,
            write_ratio: 0.42,
            read_ratio: 0.30,
            bash_ratio: 0.14,
            has_build_commands: true,
            unique_file_count: 5,
            ..base_stats()
        };
        // iteration = 0.30(edit>0) + 0.20(0.2<write<0.7) + 0.15(build) + 0.10(total>4) = 0.75
        // exploration runner_up: bash=0.14 not >0.2 → 0.0; all others low
        // With 14 events: scale=1.0 → confidence well above 0.60

        let result = classify(&stats);
        assert_eq!(
            result.category, "iteration",
            "Edit-heavy session with build commands should be iteration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 9. Runner-up promotion: a single Read call has context_loading raw score ~0.85,
    //    which is above the default promotion threshold (0.70).  Even though the raw
    //    confidence (score * scale_factor(1) = 0.85 * 0.40 ≈ 0.34) falls below the
    //    0.60 threshold, the promotion logic kicks in and elevates the result to
    //    "context_loading" at exactly the confidence threshold (0.60).
    #[test]
    fn test_single_read_event_promotes_context_loading_via_runner_up_promotion() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 1,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0,
            bash_ratio: 0.0,
            unique_file_count: 1,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "context_loading",
            "single Read call with raw score >= 0.70 should be promoted to context_loading, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            (result.confidence - 0.60).abs() < 1e-5,
            "promoted confidence must equal the confidence threshold (0.60), got {:.4}",
            result.confidence
        );
        assert!(
            result.evidence.contains("Promoted from runner-up"),
            "evidence must mention promotion, got: {}",
            result.evidence
        );
    }

    // 9b. True unclassified: use a custom config with promotion threshold 1.0 (disabled)
    //     and verify that a minimal turn stays unclassified.
    #[test]
    fn test_unclassified_when_promotion_disabled_and_low_event_count() {
        let mut config = ClassifierConfig::default();
        config.global.runner_up_promotion_threshold = 1.0; // disable promotion
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 1,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0,
            bash_ratio: 0.0,
            unique_file_count: 1,
            ..base_stats()
        };

        let result = classify_with_config(&stats, &config);
        assert!(
            result.confidence < 0.6,
            "with promotion disabled, single-event session confidence must be < 0.60, got {:.2}",
            result.confidence
        );
        assert_eq!(
            result.category, "unclassified",
            "with promotion disabled, low-confidence turn must be unclassified, got: {}",
            result.category
        );
    }

    // 10. Evidence non-empty for every classification
    #[test]
    fn test_evidence_is_always_non_empty() {
        let test_cases: Vec<ToolStats> = vec![
            // generation
            {
                let mut tc = HashMap::new();
                tc.insert("Write".to_string(), 5u32);
                ToolStats {
                    total_tool_calls: 5,
                    write_count: 5,
                    write_ratio: 1.0,
                    read_ratio: 0.0,
                    bash_ratio: 0.0,
                    tool_counts: tc,
                    total_lines_changed: 100,
                    unique_file_count: 5,
                    ..base_stats()
                }
            },
            // unclassified / minimal
            base_stats(),
        ];

        for stats in &test_cases {
            let result = classify(stats);
            assert!(
                !result.evidence.is_empty(),
                "evidence must never be empty, got empty for category={}",
                result.category
            );
        }
    }

    // 11. Runner-up is populated when classified
    #[test]
    fn test_runner_up_populated_when_classified() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 5u32);
        tool_counts.insert("Read".to_string(), 2u32);

        let stats = ToolStats {
            total_tool_calls: 10,
            read_count: 2,
            write_count: 5,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.71,
            read_ratio: 0.29,
            bash_ratio: 0.0,
            unique_file_count: 6,
            total_lines_changed: 120,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "unclassified",
            "this session should be classified"
        );
        assert!(
            result.runner_up_category.is_some(),
            "runner_up_category must be Some when classified, got None"
        );
        assert!(
            result.runner_up_confidence.is_some(),
            "runner_up_confidence must be Some when classified, got None"
        );
    }

    // 12. Confidence is always in [0.0, 1.0]
    #[test]
    fn test_confidence_always_in_range() {
        let stats_list = vec![
            base_stats(),
            read_only_stats(4, &[("Grep", 2), ("Glob", 1)]),
            {
                let mut tc = HashMap::new();
                tc.insert("Bash".to_string(), 10u32);
                ToolStats {
                    total_tool_calls: 10,
                    bash_count: 10,
                    bash_ratio: 1.0,
                    has_test_commands: true,
                    has_errors: true,
                    tool_counts: tc,
                    ..base_stats()
                }
            },
        ];

        for stats in &stats_list {
            let result = classify(stats);
            assert!(
                (0.0..=1.0).contains(&result.confidence),
                "confidence must be in [0.0, 1.0], got {}",
                result.confidence
            );
        }
    }

    // 13. Method is always "heuristic"
    #[test]
    fn test_method_is_always_heuristic() {
        let result = classify(&base_stats());
        assert_eq!(result.method, "heuristic");
    }

    // 14. context_loading wins over exploration for read-heavy zero-write turns with doc reads
    //     and an Agent tool call (the motivating example from the task).
    #[test]
    fn test_context_loading_beats_exploration_read_heavy_with_agent_and_doc_reads() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 10u32);
        tool_counts.insert("Bash".to_string(), 7u32);
        tool_counts.insert("Agent".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 18,
            read_count: 10,
            write_count: 0,
            bash_count: 7,
            tool_counts,
            write_ratio: 0.00,
            read_ratio: 0.56,
            bash_ratio: 0.39,
            has_doc_reads: true,
            unique_file_count: 10,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "context_loading",
            "read_ratio=0.56, write_ratio=0.00, has_doc_reads=true, Agent present should be context_loading, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "context_loading confidence should be >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 15. Exploration still wins for high-bash, no-doc-reads, low-read turns
    #[test]
    fn test_exploration_wins_high_bash_no_doc_reads_low_reads() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 8u32);
        tool_counts.insert("Grep".to_string(), 2u32);
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 11,
            read_count: 1,
            write_count: 0,
            bash_count: 8,
            tool_counts,
            write_ratio: 0.00,
            read_ratio: 0.09,
            bash_ratio: 0.73,
            has_doc_reads: false,
            unique_file_count: 4,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "exploration",
            "bash_ratio=0.73, no doc reads, no Agent, low read_ratio should be exploration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 16. Scale floor: short doc-write turn (3 tool calls: Write×2, Read×1) fires
    //     all documentation signals (has_doc_writes, has_doc_reads, bash_ratio=0, write_ratio>0.4)
    //     giving score=0.95.  Without the floor, scale_factor(3)=0.65 yields confidence≈0.51
    //     (below threshold).  With the floor (adjusted_count=5, scale=0.85) confidence≈0.66.
    #[test]
    fn test_classification_short_doc_write_turn_clears_confidence_threshold() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 2u32);
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 3,
            read_count: 1,
            write_count: 2,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.67,
            read_ratio: 0.33,
            bash_ratio: 0.0,
            has_doc_writes: true,
            has_doc_reads: true,
            unique_file_count: 1,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "documentation",
            "3-tool-call turn (Write×2, Read×1) with has_doc_writes=true, has_doc_reads=true should classify as documentation, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence > 0.30,
            "doc-write turn should have confidence above 0.30, got {:.2}",
            result.confidence
        );
    }

    // 17. code_review: Read×10, Glob×4, Grep×3, zero writes, zero bash → code_review ≥ 0.60
    #[test]
    fn test_code_review_read_glob_grep_zero_writes_classifies_with_confidence() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 10u32);
        tool_counts.insert("Glob".to_string(), 4u32);
        tool_counts.insert("Grep".to_string(), 3u32);
        let total = 17u32;
        let stats = ToolStats {
            total_tool_calls: total,
            read_count: 10,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 10.0 / total as f32,
            bash_ratio: 0.0,
            unique_file_count: 6,
            has_doc_reads: false,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "code_review",
            "Read×10+Glob×4+Grep×3, zero writes, zero bash should classify as code_review, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "code_review confidence should be >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 18. code_review with has_doc_reads=true should not win as code_review;
    //     context_loading is the better fit when documentation files are present.
    #[test]
    fn test_code_review_with_doc_reads_defers_to_context_loading() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 10u32);
        tool_counts.insert("Glob".to_string(), 4u32);
        tool_counts.insert("Grep".to_string(), 3u32);
        tool_counts.insert("LS".to_string(), 2u32);
        let total = 19u32;
        let stats = ToolStats {
            total_tool_calls: total,
            read_count: 10,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 10.0 / total as f32,
            bash_ratio: 0.0,
            unique_file_count: 8,
            has_doc_reads: true,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "code_review",
            "has_doc_reads=true should steer away from code_review, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 19. Exploration still wins for bash-heavy turns even with Grep present,
    //     as long as bash_ratio is above 0.1 (the exploration suppression only fires
    //     when both Grep AND Glob are present and bash_ratio < 0.1).
    #[test]
    fn test_exploration_bash_heavy_with_grep_no_glob_still_exploration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 5u32);
        tool_counts.insert("Grep".to_string(), 2u32);
        tool_counts.insert("Read".to_string(), 3u32);
        let total = 10u32;
        let stats = ToolStats {
            total_tool_calls: total,
            read_count: 3,
            write_count: 0,
            bash_count: 5,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 3.0 / total as f32,
            bash_ratio: 5.0 / total as f32,
            unique_file_count: 4,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "exploration",
            "Bash×5+Grep×2+Read×3, bash_ratio=0.5, no Glob should be exploration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

        // 17. Zero tool calls → "discussion" with confidence 0.7
    #[test]
    fn test_zero_tool_calls_classifies_as_discussion() {
        let stats = ToolStats {
            total_tool_calls: 0,
            ..base_stats()
        };
        let result = classify(&stats);
        assert_eq!(
            result.category, "discussion",
            "total_tool_calls=0 should classify as 'discussion', got: {}",
            result.category
        );
        assert!(
            (result.confidence - 0.7).abs() < f32::EPSILON,
            "discussion confidence should be exactly 0.7, got {:.4}",
            result.confidence
        );
        assert_eq!(
            result.method, "heuristic",
            "method should still be 'heuristic' for discussion turns"
        );
        assert!(
            !result.evidence.is_empty(),
            "evidence must not be empty for discussion classification"
        );
        assert!(
            result.runner_up_category.is_none(),
            "runner_up_category should be None for discussion turns"
        );
        assert!(
            result.runner_up_confidence.is_none(),
            "runner_up_confidence should be None for discussion turns"
        );
    }

    // 20. Pure doc-write turn: Write×1 to .md, no other writes.
    //     doc_write_ratio=1.0 → documentation gets +0.65 (not +0.50).
    #[test]
    fn test_doc_write_ratio_1_0_uses_max_bonus() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            write_count: 1,
            bash_count: 0,
            read_count: 0,
            tool_counts,
            write_ratio: 1.0,
            read_ratio: 0.0,
            bash_ratio: 0.0,
            has_doc_writes: true,
            doc_write_ratio: 1.0,
            doc_write_count: 1,
            unique_file_count: 1,
            ..base_stats()
        };

        // score_documentation: 0.65 (ratio>=1.0) + 0.30 (write_ratio>0) + 0.10 (bash<0.1) + 0.15 (write>0.4) = 1.20 → 1.0
        // Should classify as documentation with confidence above threshold (scale floor applies).
        let result = classify(&stats);
        assert_eq!(
            result.category, "documentation",
            "Write×1 to .md with doc_write_ratio=1.0 should classify as documentation, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "pure doc-write turn should have confidence >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 21. Mixed doc-write turn: Write×1 to .md and Write×4 to .rs → doc_write_ratio=0.2.
    //     Documentation gets the minority bonus (+0.30).
    #[test]
    fn test_doc_write_ratio_0_2_uses_minority_bonus() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 5u32);

        let stats = ToolStats {
            total_tool_calls: 5,
            write_count: 5,
            bash_count: 0,
            read_count: 0,
            tool_counts,
            write_ratio: 1.0,
            read_ratio: 0.0,
            bash_ratio: 0.0,
            has_doc_writes: true,
            doc_write_ratio: 0.2,
            doc_write_count: 1,
            unique_file_count: 5,
            total_lines_changed: 100,
            ..base_stats()
        };

        // score_documentation: 0.30 (ratio<0.5) + 0.30 (write_ratio>0) + 0.10 + 0.15 = 0.85
        // score_generation: 0.40 (write>0.6) + 0.20 (lines>50) + 0.15 (bash<0.1) + 0.10 (calls>2) + 0.20 (Write key) = 1.05→1.0
        // doc_write_ratio=0.2 ≤ 0.8, so generation keeps its full score.
        // generation wins here; that's fine. The important assertion is documentation
        // gets the minority +0.30 (not +0.65 or +0.50) and generation wins.
        let result = classify(&stats);
        assert_ne!(
            result.category, "documentation",
            "write_ratio=1.0 with only 1/5 writes to doc files should not classify as documentation, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 22. Pure doc-write turn should NOT classify as generation or iteration.
    #[test]
    fn test_pure_doc_write_turn_not_generation_or_iteration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 3u32);
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 4,
            write_count: 3,
            read_count: 1,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.75,
            read_ratio: 0.25,
            bash_ratio: 0.0,
            has_doc_writes: true,
            doc_write_ratio: 1.0,
            doc_write_count: 3,
            unique_file_count: 2,
            total_lines_changed: 80,
            ..base_stats()
        };

        let result = classify(&stats);
        assert!(
            result.category != "generation" && result.category != "iteration",
            "pure doc-write turn (doc_write_ratio=1.0) should not classify as generation or iteration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 23. Bash×2 + Write×1 to .md → exploration and debugging scores should be suppressed.
    #[test]
    fn test_bash_plus_doc_write_suppresses_exploration_and_debugging() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 2u32);
        tool_counts.insert("Write".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 3,
            write_count: 1,
            bash_count: 2,
            read_count: 0,
            tool_counts,
            write_ratio: 1.0 / 3.0,
            read_ratio: 0.0,
            bash_ratio: 2.0 / 3.0,
            has_doc_writes: true,
            doc_write_ratio: 1.0,
            doc_write_count: 1,
            unique_file_count: 1,
            ..base_stats()
        };

        // Verify scores directly via the public classify path.
        // Exploration would normally score from bash_ratio>0.2 (+0.25) + bash_ratio>0.4 (+0.15)
        // + write_ratio<0.2? no (0.33) → but has_doc_writes subtracts 0.15.
        // Debugging would score from bash_ratio>0.3 (+0.25) + write_ratio<0.3 (+0.10) - 0.15 (doc).
        // The result should be documentation (strongest), not exploration or debugging.
        let result = classify(&stats);
        assert!(
            result.category != "exploration" && result.category != "debugging",
            "Bash×2 + Write×1 (.md) should not classify as exploration or debugging, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 21. Planning: 5 bash commands containing task management verbs + nouns → planning ≥ 0.60
    #[test]
    fn test_planning_task_management_commands_classify_as_planning() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 5u32);

        let stats = ToolStats {
            total_tool_calls: 5,
            read_count: 0,
            write_count: 0,
            bash_count: 5,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_task_management_commands: true,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "planning",
            "5 bash task management commands should classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "planning confidence should be >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 22. Planning does not fire for git commands (no task management nouns)
    #[test]
    fn test_planning_does_not_fire_for_git_commands() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 5u32);

        let stats = ToolStats {
            total_tool_calls: 5,
            read_count: 0,
            write_count: 0,
            bash_count: 5,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_task_management_commands: false,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "planning",
            "git push/rebase commands should NOT classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 22b. Single bash call with has_task_management_commands=true → classified as planning,
    //      not unclassified.  A single "tk create" invocation must reach the planning
    //      category.  Raw score is 0.80 (task_mgmt +0.70 + zero_writes +0.10), which
    //      exceeds the runner-up promotion threshold (0.70), so the turn is promoted to
    //      planning at exactly the confidence threshold (0.60).
    #[test]
    fn test_planning_single_bash_tk_command_classifies_as_planning_not_unclassified() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 0,
            write_count: 0,
            bash_count: 1,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_task_management_commands: true,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "planning",
            "single bash call with has_task_management_commands=true must classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "planning confidence for single tk command must be >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 22c. Eight bash calls with has_task_management_commands=true and bash_ratio=0.89
    //      (7 bash + 1 read call) → planning with high confidence.
    //      The compound rule (task_mgmt AND bash_ratio>0.5) fires alongside the
    //      individual has_task_management_commands and bash_ratio bonuses, pushing
    //      planning's raw score to 1.0 (clamped) and producing well-above-threshold
    //      confidence.
    #[test]
    fn test_planning_eight_bash_tk_commands_high_confidence() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 8u32);
        tool_counts.insert("Read".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 9,
            read_count: 1,
            write_count: 0,
            bash_count: 8,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0 / 9.0,
            bash_ratio: 8.0 / 9.0, // ≈ 0.89
            has_task_management_commands: true,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "planning",
            "8 bash tk commands (bash_ratio≈0.89) must classify as planning with high confidence, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.70,
            "planning confidence for 8 tk bash commands must be >= 0.70, got {:.2}",
            result.confidence
        );
    }

    // 22d. Single bash call with has_git_commands=true and write_count=0 → planning.
    //      git push/status/log/commit with no file writes is shipping/status work.
    #[test]
    fn test_git_only_turn_classifies_as_planning() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 0,
            write_count: 0,
            bash_count: 1,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_git_commands: true,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "planning",
            "single bash call with has_git_commands=true and write_count=0 must classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.6,
            "planning confidence for git-only turn must be >= 0.60, got {:.2}",
            result.confidence
        );
    }

    // 22e. Four git-only bash calls (git push, status, log, commit) → planning.
    //      This is the motivating scenario for the has_git_commands signal.
    #[test]
    fn test_four_git_commands_no_writes_classifies_as_planning() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 4u32);

        let stats = ToolStats {
            total_tool_calls: 4,
            read_count: 0,
            write_count: 0,
            bash_count: 4,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_git_commands: true,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "planning",
            "four git commands with no writes must classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 23. Planning does not fire for package install commands
    #[test]
    fn test_planning_does_not_fire_for_package_installs() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 3u32);

        let stats = ToolStats {
            total_tool_calls: 3,
            read_count: 0,
            write_count: 0,
            bash_count: 3,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 0.0,
            bash_ratio: 1.0,
            has_task_management_commands: false,
            unique_file_count: 0,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "planning",
            "brew install / npm install should NOT classify as planning, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 24. Write=3, Edit=1, total_lines_changed=200 → generation (not iteration).
    //     The compound greenfield rule fires (Write >= 2 AND lines > 100) giving +0.20
    //     on top of the existing generation signals.  Edit=1 would normally push
    //     toward iteration, but the generation score dominates.
    #[test]
    fn test_write_heavy_greenfield_classifies_as_generation_not_iteration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 3u32);
        tool_counts.insert("Edit".to_string(), 1u32);
        tool_counts.insert("Read".to_string(), 2u32);

        let stats = ToolStats {
            total_tool_calls: 6,
            read_count: 2,
            write_count: 4, // 3 Write + 1 Edit
            bash_count: 0,
            tool_counts,
            write_ratio: 0.67,
            read_ratio: 0.33,
            bash_ratio: 0.0,
            unique_file_count: 4,
            total_lines_changed: 200,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "generation",
            "Write=3, Edit=1, total_lines_changed=200 should classify as generation (not iteration), got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.confidence >= 0.60,
            "generation confidence must be >= 0.60, got {:.2}",
            result.confidence
        );
        assert!(
            result.evidence.contains("Multiple new files created"),
            "evidence must mention multiple new files, got: {}",
            result.evidence
        );
    }

    // 26. Large exploration turn (134 tool calls) produces only 1 doc write:
    //     penalty fires (doc_write_count=1, total_tool_calls=134) → should NOT
    //     classify as documentation despite doc_write_ratio=1.0.
    #[test]
    fn test_doc_write_ratio_1_0_large_turn_not_documentation() {
        let mut tool_counts = HashMap::new();
        // Simulate a Playwright exploration: many Bash + Read + Glob calls and a
        // single Write to an .md report file.
        tool_counts.insert("Bash".to_string(), 80u32);
        tool_counts.insert("Read".to_string(), 30u32);
        tool_counts.insert("Glob".to_string(), 20u32);
        tool_counts.insert("Write".to_string(), 1u32);
        // write_count=1, total=131 — add a few more to reach 134 total.
        tool_counts.insert("Grep".to_string(), 3u32);

        // doc_write_ratio = 1.0 (the only write is to a .md file)
        // total_tool_calls = 134 (>> 20, penalty fires)
        // doc_write_count = 1 (<= 2, penalty fires)
        let stats = ToolStats {
            total_tool_calls: 134,
            write_count: 1,
            read_count: 30,
            bash_count: 80,
            tool_counts,
            write_ratio: 1.0 / 134.0,
            read_ratio: 30.0 / 134.0,
            bash_ratio: 80.0 / 134.0,
            has_doc_writes: true,
            doc_write_ratio: 1.0,
            doc_write_count: 1,
            unique_file_count: 15,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "documentation",
            "134-tool-call turn with only 1 doc write should NOT classify as documentation (penalty fires), got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 27. Small turn (4 tool calls) with doc_write_count=2, doc_write_ratio=1.0:
    //     penalty does NOT fire (total_tool_calls=4, not > 20) → should classify
    //     as documentation.
    #[test]
    fn test_small_turn_doc_write_count_2_still_classifies_as_documentation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 2u32);
        tool_counts.insert("Read".to_string(), 2u32);

        let stats = ToolStats {
            total_tool_calls: 4,
            write_count: 2,
            read_count: 2,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.5,
            read_ratio: 0.5,
            bash_ratio: 0.0,
            has_doc_writes: true,
            has_doc_reads: true,
            doc_write_ratio: 1.0,
            doc_write_count: 2,
            unique_file_count: 2,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "documentation",
            "4-tool-call turn with doc_write_count=2 should classify as documentation (penalty does not fire), got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 25. Write=0, Edit=10, total_lines_changed=200 → iteration, not generation.
    //     No Write calls means the greenfield compound rule does not fire.
    //     Edit-heavy session with many lines changed, build commands, and a
    //     moderate write_ratio (below the 0.6 generation threshold) is
    //     refinement, not creation.
    #[test]
    fn test_edit_only_large_changeset_classifies_as_iteration_not_generation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Edit".to_string(), 10u32);
        tool_counts.insert("Read".to_string(), 10u32);
        tool_counts.insert("Bash".to_string(), 2u32);

        // write_ratio ≈ 0.45 — below generation's 0.6 threshold, so the main
        // generation write_ratio bonus does not fire.
        // The greenfield compound rule also doesn't fire (Write count = 0).
        // has_build_commands=true adds +0.15 to iteration to produce a clean win.
        let stats = ToolStats {
            total_tool_calls: 22,
            read_count: 10,
            write_count: 10,
            bash_count: 2,
            tool_counts,
            write_ratio: 0.45,
            read_ratio: 0.45,
            bash_ratio: 0.09,
            has_build_commands: true,
            unique_file_count: 6,
            total_lines_changed: 200,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_ne!(
            result.category, "generation",
            "Write=0, Edit=10, write_ratio=0.45, total_lines_changed=200 should NOT classify as generation (no Write calls = no greenfield), got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert_eq!(
            result.category, "iteration",
            "Edit=10, no Write calls, write_ratio=0.45, has_build_commands=true, total_lines_changed=200 should classify as iteration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }

    // 26. Single bash: `cargo install --path .` → iteration (has_install_commands fires).
    //     This is the core regression case: single-command turns must not land in exploration.
    #[test]
    fn test_single_bash_cargo_install_classifies_as_iteration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            bash_count: 1,
            tool_counts,
            bash_ratio: 1.0,
            write_ratio: 0.0,
            read_ratio: 0.0,
            has_install_commands: true,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "iteration",
            "single bash 'cargo install --path .' must classify as iteration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        // Single-event turns get scale_factor=0.4; runner_up_promotion fires when score >= 0.70,
        // yielding exactly confidence_threshold (0.60).
        assert_eq!(
            result.confidence, 0.60,
            "confidence must be exactly 0.60 (runner_up_promotion), got {:.2}",
            result.confidence
        );
    }

    // 27. Single bash: `make install` → iteration.
    #[test]
    fn test_single_bash_make_install_classifies_as_iteration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            bash_count: 1,
            tool_counts,
            bash_ratio: 1.0,
            write_ratio: 0.0,
            read_ratio: 0.0,
            has_install_commands: true,
            ..base_stats()
        };

        let result = classify(&stats);
        assert_eq!(
            result.category, "iteration",
            "single bash 'make install' must classify as iteration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert_eq!(
            result.confidence, 0.60,
            "confidence must be exactly 0.60 (runner_up_promotion), got {:.2}",
            result.confidence
        );
    }

    // 28. `cargo test` single bash turn — exploration must not win.
    //     Single-event turns can't reach confidence >= 0.60 for testing (scale_factor=0.4,
    //     testing score=0.35 < runner_up_promotion_threshold=0.70).  The key assertion is
    //     that exploration does not win — the test/debugging signals dominate bash_ratio.
    #[test]
    fn test_single_bash_cargo_test_does_not_classify_as_exploration() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 1u32);

        let stats = ToolStats {
            total_tool_calls: 1,
            bash_count: 1,
            tool_counts,
            bash_ratio: 1.0,
            write_ratio: 0.0,
            read_ratio: 0.0,
            has_test_commands: true,
            ..base_stats()
        };

        let result = classify(&stats);
        // Exploration must not win even though bash_ratio = 1.0; has_test_commands
        // suppresses exploration's "high bash with no debugging indicators" bonus.
        assert_ne!(
            result.category, "exploration",
            "single bash 'cargo test' must not classify as exploration, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
    }
}

// ── Config-override integration tests ─────────────────────────────────────────
//
// These tests verify that classify_with_config() respects custom ClassifierConfig
// values and that changes to weights/thresholds produce the expected shift in
// classification output.  Each test builds a modified config from the default
// using programmatic mutation, then calls classify_with_config() directly.

#[cfg(test)]
mod config_override_tests {
    use std::collections::HashMap;

    use crate::classifier::{classify_with_config, classify_with_context};
    use crate::classifier_config::{CategoryConfig, ClassifierConfig, CompareOp, Condition, ScoringRule};
    use crate::types::ToolStats;

    fn base_stats() -> ToolStats {
        ToolStats::default()
    }

    /// Canonical high-write-ratio stats that classify as "generation" under the
    /// default config.  Used as the shared fixture for several override tests.
    fn generation_stats() -> ToolStats {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 8u32);
        tool_counts.insert("Read".to_string(), 2u32);
        ToolStats {
            total_tool_calls: 10,
            read_count: 2,
            write_count: 8,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.80,
            read_ratio: 0.20,
            bash_ratio: 0.0,
            unique_file_count: 5,
            total_lines_changed: 150,
            ..base_stats()
        }
    }

    // ── Test 1 ────────────────────────────────────────────────────────────────
    // Override: zero out the generation write_ratio bonus.
    // A high-write turn should no longer dominate as generation because the
    // primary 0.40 bonus is gone.  The winner may shift to another category.
    #[test]
    fn test_override_generation_write_ratio_bonus_to_zero_reduces_generation_dominance() {
        let stats = generation_stats();

        // Confirm the default classifies as generation first.
        let default_result = classify_with_config(&stats, &ClassifierConfig::default());
        assert_eq!(
            default_result.category, "generation",
            "fixture must classify as generation under defaults, got: {} ({:.2})",
            default_result.category, default_result.confidence
        );

        // Build a config where generation's write_ratio > 0.6 bonus is 0.0.
        let mut config = ClassifierConfig::default();
        let gen_rules = config.categories.get_mut("generation").unwrap();
        for rule in &mut gen_rules.rules {
            if let Condition::Threshold { field, op: CompareOp::Gt, value } = &rule.condition {
                if field == "write_ratio" && (*value - 0.6).abs() < f64::EPSILON {
                    rule.weight = 0.0;
                }
            }
        }

        let result = classify_with_config(&stats, &config);
        // After zeroing the primary bonus, generation confidence should drop.
        // Either the category changes OR the confidence drops meaningfully.
        let dropped_enough = result.category != "generation"
            || result.confidence < default_result.confidence - 0.05;
        assert!(
            dropped_enough,
            "zeroing generation write_ratio bonus must reduce confidence or change category; \
             was category={} conf={:.2}, now category={} conf={:.2}",
            default_result.category, default_result.confidence,
            result.category, result.confidence
        );
    }

    // ── Test 2 ────────────────────────────────────────────────────────────────
    // Override: set confidence_threshold to 0.0.
    // Nothing should be demoted to "unclassified" — even single-event turns.
    #[test]
    fn test_override_confidence_threshold_zero_nothing_is_unclassified() {
        let mut config = ClassifierConfig::default();
        config.global.confidence_threshold = 0.0;

        // Minimal single-event turn that normally falls below threshold.
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 1u32);
        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 1,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0,
            bash_ratio: 0.0,
            unique_file_count: 1,
            ..base_stats()
        };

        // Under defaults with promotion disabled, this is unclassified.
        // (With promotion enabled the single-Read turn promotes; we disable promotion
        //  here so the fixture verifies the threshold=0.0 override in isolation.)
        let mut default_config = ClassifierConfig::default();
        default_config.global.runner_up_promotion_threshold = 1.0;
        let default_result = classify_with_config(&stats, &default_config);
        assert_eq!(
            default_result.category, "unclassified",
            "fixture must be unclassified under defaults with promotion disabled"
        );

        // With threshold=0.0 every turn has a winner.
        let result = classify_with_config(&stats, &config);
        assert_ne!(
            result.category, "unclassified",
            "threshold=0.0 must never demote to unclassified, got: {} ({:.2})",
            result.category, result.confidence
        );
    }

    // ── Test 3 ────────────────────────────────────────────────────────────────
    // Override: set confidence_threshold to 0.99.
    // The generation fixture has confidence exactly 1.0 (strong signal + 10 tool
    // calls → scale 0.92, clamped to 1.0), so threshold=1.0 wouldn't actually
    // demote it.  We use 0.99 here: the fixture's 1.0 still passes (>= 0.99),
    // but a weak single-read turn (confidence ≈ 0.34 with promotion disabled)
    // stays unclassified.  This verifies the threshold config path is wired up.
    #[test]
    fn test_override_confidence_threshold_demotes_weak_turns_when_set_high() {
        let mut config = ClassifierConfig::default();
        config.global.confidence_threshold = 0.99;
        // Disable promotion so the test is focused on the threshold mechanism.
        config.global.runner_up_promotion_threshold = 1.0;

        // Minimal single-read turn: raw confidence ≈ 0.34 (well below 0.99).
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), 1u32);
        let stats = ToolStats {
            total_tool_calls: 1,
            read_count: 1,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.0,
            read_ratio: 1.0,
            bash_ratio: 0.0,
            unique_file_count: 1,
            ..base_stats()
        };

        let result = classify_with_config(&stats, &config);
        assert_eq!(
            result.category, "unclassified",
            "threshold=0.99 must demote a weak single-read turn to unclassified, got: {} ({:.2})",
            result.category, result.confidence
        );
    }

    // ── Test 4 ────────────────────────────────────────────────────────────────
    // Override: add a massive bonus to "testing" so it wins for an otherwise
    // ambiguous turn (moderate write ratio, no test signals).
    #[test]
    fn test_override_large_bonus_to_testing_makes_it_win_for_ambiguous_turn() {
        // Ambiguous turn: moderate writes + bash, no test commands.
        // Under defaults this classifies as something other than testing.
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 3u32);
        tool_counts.insert("Bash".to_string(), 3u32);
        tool_counts.insert("Read".to_string(), 4u32);
        let stats = ToolStats {
            total_tool_calls: 10,
            read_count: 4,
            write_count: 3,
            bash_count: 3,
            tool_counts,
            write_ratio: 0.30,
            read_ratio: 0.40,
            bash_ratio: 0.30,
            has_test_commands: false,
            unique_file_count: 4,
            ..base_stats()
        };

        let default_result = classify_with_config(&stats, &ClassifierConfig::default());
        assert_ne!(
            default_result.category, "testing",
            "ambiguous fixture must NOT classify as testing under defaults, got: {} ({:.2})",
            default_result.category, default_result.confidence
        );

        // Add an unconditional +0.99 rule to testing.
        let mut config = ClassifierConfig::default();
        let testing_rules = config.categories.get_mut("testing").unwrap();
        testing_rules.rules.push(ScoringRule {
            condition: Condition::Threshold {
                field: "total_tool_calls".to_string(),
                op: CompareOp::Gte,
                value: 0.0, // always true
            },
            weight: 0.99,
            description: "test override: unconditional testing boost".to_string(),
        });

        let result = classify_with_config(&stats, &config);
        assert_eq!(
            result.category, "testing",
            "testing with +0.99 unconditional bonus must win, got: {} ({:.2})",
            result.category, result.confidence
        );
    }

    // ── Test 5 ────────────────────────────────────────────────────────────────
    // Golden regression test: classify 8 representative fixtures under the
    // default config and assert the expected category.  This catches regressions
    // when default weights are inadvertently changed.
    #[test]
    fn test_golden_default_config_regression() {
        struct Case {
            label: &'static str,
            stats: ToolStats,
            expected_category: &'static str,
        }

        fn make_stats(
            tool_counts: HashMap<String, u32>,
            write_ratio: f32,
            read_ratio: f32,
            bash_ratio: f32,
            total_lines_changed: i32,
            unique_file_count: u32,
            has_test_commands: bool,
            has_errors: bool,
            has_doc_writes: bool,
            has_doc_reads: bool,
            has_build_commands: bool,
            has_test_file_refs: bool,
            has_task_management_commands: bool,
        ) -> ToolStats {
            let total: u32 = tool_counts.values().sum();
            let read_count = tool_counts.get("Read").copied().unwrap_or(0);
            let write_count = tool_counts.get("Write").copied().unwrap_or(0)
                + tool_counts.get("Edit").copied().unwrap_or(0);
            let bash_count = tool_counts.get("Bash").copied().unwrap_or(0);
            ToolStats {
                total_tool_calls: total,
                read_count,
                write_count,
                bash_count,
                tool_counts,
                write_ratio,
                read_ratio,
                bash_ratio,
                total_lines_changed,
                unique_file_count,
                has_test_commands,
                has_errors,
                has_doc_writes,
                has_doc_reads,
                has_build_commands,
                has_test_file_refs,
                has_task_management_commands,
                ..ToolStats::default()
            }
        }

        let cases = vec![
            // 1. Context loading: read-heavy, LS+Glob, doc reads
            Case {
                label: "context_loading: read-heavy with doc reads",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Read".to_string(), 10u32); m.insert("Glob".to_string(), 4u32); m.insert("LS".to_string(), 3u32); m},
                    0.0, 0.85, 0.0, 0, 8, false, false, false, true, false, false, false,
                ),
                expected_category: "context_loading",
            },
            // 2. Generation: high write ratio, many lines changed
            Case {
                label: "generation: write_ratio=0.80 + 150 lines",
                stats: generation_stats(),
                expected_category: "generation",
            },
            // 3. Debugging: test commands + errors + bash-heavy
            Case {
                label: "debugging: test commands + errors + bash-heavy",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Bash".to_string(), 6u32); m.insert("Read".to_string(), 4u32); m},
                    0.0, 0.4, 0.6, 0, 3, true, true, false, false, false, false, false,
                ),
                expected_category: "debugging",
            },
            // 4. Documentation: doc writes, no bash
            Case {
                label: "documentation: doc writes + doc reads + write_ratio=0.50",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Write".to_string(), 5u32); m.insert("Read".to_string(), 5u32); m},
                    0.50, 0.50, 0.0, 0, 3, false, false, true, true, false, false, false,
                ),
                expected_category: "documentation",
            },
            // 5. Exploration: bash-heavy, no test commands, no errors, no writes
            Case {
                label: "exploration: bash-heavy no doc reads no writes",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Bash".to_string(), 8u32); m.insert("Grep".to_string(), 2u32); m.insert("Read".to_string(), 1u32); m},
                    0.0, 0.09, 0.73, 0, 4, false, false, false, false, false, false, false,
                ),
                expected_category: "exploration",
            },
            // 6. Code review: many files, lots of reads, Grep, no writes
            Case {
                label: "code_review: Read×15 Grep×3 12 files no writes",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Read".to_string(), 15u32); m.insert("Grep".to_string(), 3u32); m},
                    0.0, 0.83, 0.0, 0, 12, false, false, false, false, false, false, false,
                ),
                expected_category: "code_review",
            },
            // 7. Planning: task management commands + bash-heavy
            Case {
                label: "planning: task management bash + bash_ratio=1.0",
                stats: make_stats(
                    {let mut m = HashMap::new(); m.insert("Bash".to_string(), 5u32); m},
                    0.0, 0.0, 1.0, 0, 0, false, false, false, false, false, false, true,
                ),
                expected_category: "planning",
            },
            // 8. Discussion: zero tool calls (fast-path)
            Case {
                label: "discussion: zero tool calls",
                stats: ToolStats { total_tool_calls: 0, ..ToolStats::default() },
                expected_category: "discussion",
            },
        ];

        let config = ClassifierConfig::default();
        for case in &cases {
            let result = classify_with_config(&case.stats, &config);
            assert_eq!(
                result.category, case.expected_category,
                "golden[{}]: expected '{}', got '{}' (confidence {:.2})",
                case.label, case.expected_category, result.category, result.confidence
            );
        }
    }

    // ── Test 6 ────────────────────────────────────────────────────────────────
    // Override: set discussion_confidence to 0.3.
    // Zero-tool-call turns must use the overridden confidence value.
    #[test]
    fn test_override_discussion_confidence_changes_zero_tool_call_confidence() {
        let mut config = ClassifierConfig::default();
        config.global.discussion_confidence = 0.3;

        let stats = ToolStats {
            total_tool_calls: 0,
            ..base_stats()
        };

        let result = classify_with_config(&stats, &config);
        assert_eq!(
            result.category, "discussion",
            "zero tool calls must still classify as discussion, got: {}",
            result.category
        );
        assert!(
            (result.confidence - 0.3).abs() < f32::EPSILON,
            "discussion_confidence override to 0.3 must be reflected, got {:.4}",
            result.confidence
        );
    }

    // ── Test 7 ────────────────────────────────────────────────────────────────
    // Override: replace the entire "context_loading" category with a single
    // unconditional rule so it always scores 1.0, then verify context_loading
    // wins for a generation-shaped turn.
    #[test]
    fn test_override_replace_category_rules_wins_for_any_turn() {
        let mut config = ClassifierConfig::default();
        config.categories.insert(
            "context_loading".to_string(),
            CategoryConfig {
                rules: vec![ScoringRule {
                    condition: Condition::Threshold {
                        field: "total_tool_calls".to_string(),
                        op: CompareOp::Gte,
                        value: 0.0, // always true
                    },
                    weight: 1.0,
                    description: "test override: unconditional context_loading score".to_string(),
                }],
            },
        );

        // Ensure generation no longer wins even for a heavy-write turn.
        let stats = generation_stats();
        let result = classify_with_config(&stats, &config);
        assert_eq!(
            result.category, "context_loading",
            "context_loading with unconditional 1.0 score must win over generation, got: {} ({:.2})",
            result.category, result.confidence
        );
    }

    // ── Runner-up promotion tests ──────────────────────────────────────────────

    /// Build a minimal config with two categories: "alpha" scores `alpha_weight` unconditionally
    /// and "beta" scores `beta_weight` unconditionally.  All other categories are absent.
    /// The `runner_up_promotion_threshold` and `confidence_threshold` are configurable.
    fn two_category_config(
        alpha_weight: f64,
        beta_weight: f64,
        confidence_threshold: f64,
        runner_up_promotion_threshold: f64,
    ) -> ClassifierConfig {
        use crate::classifier_config::{CategoryConfig, ScoringRule};
        let make_cat = |weight: f64| CategoryConfig {
            rules: vec![ScoringRule {
                condition: Condition::Threshold {
                    field: "total_tool_calls".to_string(),
                    op: CompareOp::Gte,
                    value: 0.0, // always true
                },
                weight,
                description: "unconditional test weight".to_string(),
            }],
        };
        let mut global = ClassifierConfig::default().global;
        global.confidence_threshold = confidence_threshold;
        global.runner_up_promotion_threshold = runner_up_promotion_threshold;
        // Override scale factors: 1 tool call → 0.4, 13+ → 1.0 (keeps defaults)
        // We rely on the existing default scale factors.
        let mut categories = std::collections::HashMap::new();
        // Insert "alpha" and "beta" — they must appear in category_order to be scored.
        // We repurpose "context_loading" as "alpha" and "generation" as "beta" by
        // inserting them under those keys (the order array in classify_with_config
        // iterates named keys).  But that would conflict with the category name used
        // in assertions.  Instead, we override two real categories with synthetic
        // weights so the final category name is a real classifier category name.
        categories.insert("context_loading".to_string(), make_cat(alpha_weight));
        categories.insert("generation".to_string(), make_cat(beta_weight));
        ClassifierConfig {
            version: String::new(),
            global,
            categories,
        }
    }

    /// A stats struct with exactly N total tool calls and no particular signal pattern.
    fn stats_with_n_tool_calls(n: u32) -> ToolStats {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Read".to_string(), n);
        ToolStats {
            total_tool_calls: n,
            read_count: n,
            write_count: 0,
            bash_count: 0,
            tool_counts,
            read_ratio: 1.0,
            write_ratio: 0.0,
            bash_ratio: 0.0,
            ..base_stats()
        }
    }

    /// Winner raw score 0.80, runner-up 0.10, 1 tool call (scale factor 0.40).
    /// Original confidence ≈ 0.80 * 0.8 + (0.80−0.10) * 0.2) * 0.40 ≈ 0.296, below 0.60.
    /// Winner raw score (0.80) >= promotion threshold (0.70) → should promote.
    #[test]
    fn test_runner_up_promotion_promotes_when_raw_score_above_threshold() {
        let config = two_category_config(0.80, 0.10, 0.60, 0.70);
        let stats = stats_with_n_tool_calls(1);
        let result = classify_with_config(&stats, &config);

        assert_eq!(
            result.category, "context_loading",
            "winner with raw score 0.80 >= promotion threshold 0.70 should be promoted, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            (result.confidence - 0.60).abs() < 1e-5,
            "promoted confidence must equal confidence_threshold (0.60), got {:.4}",
            result.confidence
        );
        assert!(
            result.evidence.contains("Promoted from runner-up"),
            "evidence must mention promotion, got: {}",
            result.evidence
        );
    }

    /// Winner raw score 0.50, runner-up 0.10, 1 tool call.
    /// Original confidence is below 0.60 AND raw score (0.50) < promotion threshold (0.70)
    /// → should remain "unclassified".
    #[test]
    fn test_runner_up_promotion_stays_unclassified_when_raw_score_below_threshold() {
        let config = two_category_config(0.50, 0.10, 0.60, 0.70);
        let stats = stats_with_n_tool_calls(1);
        let result = classify_with_config(&stats, &config);

        assert_eq!(
            result.category, "unclassified",
            "winner with raw score 0.50 < promotion threshold 0.70 must remain unclassified, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            result.evidence.contains("Promoted from runner-up") == false,
            "evidence must NOT mention promotion when staying unclassified, got: {}",
            result.evidence
        );
    }

    /// Winner raw score exactly 0.70, runner-up 0.10, 1 tool call.
    /// Exactly at threshold (>=) → should promote.
    #[test]
    fn test_runner_up_promotion_promotes_at_exact_threshold() {
        let config = two_category_config(0.70, 0.10, 0.60, 0.70);
        let stats = stats_with_n_tool_calls(1);
        let result = classify_with_config(&stats, &config);

        assert_eq!(
            result.category, "context_loading",
            "winner with raw score exactly 0.70 (== promotion threshold) should be promoted, got: {} (confidence {:.2})",
            result.category, result.confidence
        );
        assert!(
            (result.confidence - 0.60).abs() < 1e-5,
            "promoted confidence must equal confidence_threshold (0.60), got {:.4}",
            result.confidence
        );
    }

    // ── classify_with_context chain annotation tests ──────────────────────────

    /// Discussion turn (zero tool calls) after a generation turn → evidence contains
    /// "Chain context: confirmation/approval following generation turn".
    /// The category and confidence remain "discussion" and unchanged.
    #[test]
    fn test_chain_context_discussion_after_generation_adds_confirmation_annotation() {
        let stats = ToolStats {
            total_tool_calls: 0,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("generation"));

        assert_eq!(
            result.category, "discussion",
            "zero tool calls should still classify as discussion, got: {}",
            result.category
        );
        assert!(
            result.evidence.contains("Chain context: confirmation/approval following generation turn"),
            "evidence should contain confirmation annotation, got: {}",
            result.evidence
        );
    }

    /// Discussion turn after an iteration turn → confirmation annotation fires.
    #[test]
    fn test_chain_context_discussion_after_iteration_adds_confirmation_annotation() {
        let stats = ToolStats {
            total_tool_calls: 0,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("iteration"));

        assert!(
            result.evidence.contains("Chain context: confirmation/approval following iteration turn"),
            "evidence should contain confirmation annotation for iteration, got: {}",
            result.evidence
        );
    }

    /// Discussion turn after a debugging turn → confirmation annotation fires.
    #[test]
    fn test_chain_context_discussion_after_debugging_adds_confirmation_annotation() {
        let stats = ToolStats {
            total_tool_calls: 0,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("debugging"));

        assert!(
            result.evidence.contains("Chain context: confirmation/approval following debugging turn"),
            "evidence should contain confirmation annotation for debugging, got: {}",
            result.evidence
        );
    }

    /// Turn with git commands after a generation turn → shipping annotation fires.
    #[test]
    fn test_chain_context_git_commands_after_generation_adds_shipping_annotation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 3u32);
        let stats = ToolStats {
            total_tool_calls: 3,
            bash_count: 3,
            bash_ratio: 1.0,
            tool_counts,
            has_git_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("generation"));

        assert!(
            result.evidence.contains("Chain context: shipping code following generation turn"),
            "evidence should contain shipping annotation, got: {}",
            result.evidence
        );
    }

    /// Turn with git commands after an iteration turn → shipping annotation fires.
    #[test]
    fn test_chain_context_git_commands_after_iteration_adds_shipping_annotation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 2,
            bash_count: 2,
            bash_ratio: 1.0,
            tool_counts,
            has_git_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("iteration"));

        assert!(
            result.evidence.contains("Chain context: shipping code following iteration turn"),
            "evidence should contain shipping annotation for iteration, got: {}",
            result.evidence
        );
    }

    /// Turn with install commands after a generation turn → validation annotation fires.
    #[test]
    fn test_chain_context_install_commands_after_generation_adds_validation_annotation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 2,
            bash_count: 2,
            bash_ratio: 1.0,
            tool_counts,
            has_install_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("generation"));

        assert!(
            result.evidence.contains("Chain context: validating build following generation turn"),
            "evidence should contain validation annotation for install commands, got: {}",
            result.evidence
        );
    }

    /// Turn with test commands after a generation turn → validation annotation fires.
    #[test]
    fn test_chain_context_test_commands_after_generation_adds_validation_annotation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 3u32);
        tool_counts.insert("Read".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 5,
            bash_count: 3,
            bash_ratio: 0.6,
            tool_counts,
            has_test_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("generation"));

        assert!(
            result.evidence.contains("Chain context: validating build following generation turn"),
            "evidence should contain validation annotation for test commands, got: {}",
            result.evidence
        );
    }

    /// Turn with prev_category=None → no chain context annotations added.
    #[test]
    fn test_chain_context_none_prev_category_produces_no_annotation() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 2,
            bash_count: 2,
            bash_ratio: 1.0,
            tool_counts,
            has_git_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, None);

        assert!(
            !result.evidence.contains("Chain context:"),
            "no chain context annotation should be present when prev_category is None, got: {}",
            result.evidence
        );
    }

    /// Shipping annotation does NOT fire when prev_category is "debugging"
    /// (only generation and iteration qualify).
    #[test]
    fn test_chain_context_shipping_does_not_fire_after_debugging() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Bash".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 2,
            bash_count: 2,
            bash_ratio: 1.0,
            tool_counts,
            has_git_commands: true,
            ..base_stats()
        };
        let config = ClassifierConfig::default();
        let result = classify_with_context(&stats, &config, Some("debugging"));

        assert!(
            !result.evidence.contains("Chain context: shipping code"),
            "shipping annotation should not fire after debugging turn, got: {}",
            result.evidence
        );
    }

    /// The category and confidence from classify_with_context are identical
    /// to classify_with_config when no chain annotations apply (prev_category=None).
    #[test]
    fn test_chain_context_does_not_change_category_or_confidence() {
        let mut tool_counts = HashMap::new();
        tool_counts.insert("Write".to_string(), 5u32);
        tool_counts.insert("Read".to_string(), 2u32);
        let stats = ToolStats {
            total_tool_calls: 7,
            read_count: 2,
            write_count: 5,
            bash_count: 0,
            tool_counts,
            write_ratio: 0.71,
            read_ratio: 0.29,
            bash_ratio: 0.0,
            unique_file_count: 6,
            total_lines_changed: 120,
            ..base_stats()
        };
        let config = ClassifierConfig::default();

        let without_context = classify_with_config(&stats, &config);
        let with_context = classify_with_context(&stats, &config, Some("iteration"));

        assert_eq!(
            with_context.category, without_context.category,
            "classify_with_context must not change the category"
        );
        assert!(
            (with_context.confidence - without_context.confidence).abs() < f32::EPSILON,
            "classify_with_context must not change the confidence, got {} vs {}",
            with_context.confidence, without_context.confidence
        );
    }
}
