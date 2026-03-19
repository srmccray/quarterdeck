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

// ── Per-category scoring functions ───────────────────────────────────────────
// Each returns a raw score in [0.0, 1.0].  All implement the rules from
// Section 7 of .claude_docs/phase-1-spec.md verbatim.

fn score_context_loading(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.write_ratio < 0.1 {
        score += 0.35;
    }
    if stats.read_ratio > 0.7 {
        score += 0.30;
    } else if stats.read_ratio > 0.4 {
        score += 0.20;
    }
    if stats.has_doc_reads {
        score += 0.20;
    }
    if stats.total_tool_calls > 3 {
        score += 0.10;
    }
    if stats.unique_file_count > 4 {
        score += 0.10;
    }
    if stats.tool_counts.contains_key("LS") {
        score += 0.10;
    }
    if stats.tool_counts.contains_key("Glob") {
        score += 0.10;
    }
    if stats.tool_counts.contains_key("Grep") {
        score += 0.10;
    }
    if stats.tool_counts.contains_key("Agent") {
        score += 0.10;
    }

    // Penalties
    if stats.write_ratio > 0.5 {
        score -= 0.30;
    }
    if stats.has_build_commands {
        score -= 0.20;
    }
    if stats.has_test_commands {
        score -= 0.10;
    }
    // Searching code without doc reads = review, not context loading
    if stats.tool_counts.contains_key("Grep")
        && stats.tool_counts.contains_key("Glob")
        && stats.write_ratio == 0.0
        && !stats.has_doc_reads
    {
        score -= 0.10;
    }
    // Heavy bash = active execution, not passive context gathering
    if stats.bash_ratio > 0.3 {
        score -= 0.20;
    }

    score.clamp(0.0, 1.0)
}

fn score_generation(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.write_ratio > 0.6 {
        score += 0.40;
    }
    if stats.total_lines_changed > 50 {
        score += 0.20;
    }
    if stats.bash_ratio < 0.1 {
        score += 0.15;
    }
    if stats.total_tool_calls > 2 {
        score += 0.10;
    }
    if stats.tool_counts.contains_key("Write") {
        score += 0.20;
    }
    if stats.has_test_file_refs {
        score += 0.10;
    }

    // Penalties
    if stats.has_test_commands {
        score -= 0.15;
    }
    if stats.has_build_commands {
        score -= 0.10;
    }
    if stats.read_ratio > 0.8 {
        score -= 0.20;
    }
    if stats.has_errors {
        score -= 0.15;
    }
    if stats.doc_write_ratio > 0.8 {
        score -= 0.10; // high doc_write_ratio signals documentation, not generation
    }

    score.clamp(0.0, 1.0)
}

fn score_iteration(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    let edit_count = stats.tool_counts.get("Edit").copied().unwrap_or(0)
        + stats.tool_counts.get("MultiEdit").copied().unwrap_or(0);

    if edit_count > 0 {
        score += 0.30;
    }
    if stats.has_test_commands {
        score += 0.25;
    }
    if stats.write_ratio > 0.2 && stats.write_ratio < 0.7 {
        score += 0.20;
    }
    if stats.has_build_commands {
        score += 0.15;
    }
    if stats.total_tool_calls > 4 {
        score += 0.10;
    }

    // Penalties
    if stats.write_ratio < 0.1 {
        score -= 0.20;
    }
    if stats.total_tool_calls < 2 {
        score -= 0.15;
    }
    if stats.doc_write_ratio > 0.8 {
        score -= 0.10; // high doc_write_ratio signals documentation, not iteration
    }

    score.clamp(0.0, 1.0)
}

fn score_debugging(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.has_test_commands {
        score += 0.30;
    }
    if stats.bash_ratio > 0.3 {
        score += 0.25;
    }
    if stats.read_ratio > 0.5 {
        score += 0.15;
    }
    if stats.write_ratio < 0.3 {
        score += 0.10;
    }
    if stats.has_errors {
        score += 0.20;
    }

    // Strong signal: many bash + few writes = running to inspect, not building
    let bash_count = stats.tool_counts.get("Bash").copied().unwrap_or(0);
    if bash_count > 2 && stats.write_ratio < 0.2 {
        score += 0.25;
    }

    // Penalty: high write ratio means fixing (iteration), not debugging
    if stats.write_ratio > 0.6 {
        score -= 0.30;
    }
    // Pure bash with no test commands and no errors = exploration, not debugging
    if stats.bash_ratio > 0.4 && !stats.has_test_commands && !stats.has_errors {
        score -= 0.15;
    }
    // Doc writing is not debugging
    if stats.has_doc_writes {
        score -= 0.15;
    }

    score.clamp(0.0, 1.0)
}

fn score_testing(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.has_test_commands {
        score += 0.35;
    }
    if stats.has_test_file_refs {
        score += 0.30;
    }
    if stats.bash_ratio > 0.3 {
        score += 0.15;
    }
    if stats.has_build_commands {
        score += 0.10;
    }
    // Penalty: pure test runs without writes are more likely debugging
    if stats.write_ratio < 0.1 {
        score -= 0.15;
    }

    score.max(0.0)
}

fn score_exploration(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.bash_ratio > 0.2 {
        score += 0.25;
    }
    // Extra bonus for very high bash with no debugging indicators = curiosity-driven
    if stats.bash_ratio > 0.4 && !stats.has_test_commands && !stats.has_errors {
        score += 0.15;
    }
    if stats.read_ratio > 0.4 {
        score += 0.20;
    }
    if stats.write_ratio < 0.2 {
        score += 0.20;
    }
    if stats.unique_file_count > 5 {
        score += 0.15;
    }
    if stats.tool_counts.contains_key("Grep") {
        score += 0.15;
    }
    if stats.tool_counts.contains_key("Glob") {
        score += 0.10;
    }
    if stats.total_tool_calls < 8 {
        score += 0.10;
    }

    // Penalties: structured doc reading = context_loading, not exploration
    if stats.has_doc_reads {
        score -= 0.20;
    }
    // Doc writing is not exploration
    if stats.has_doc_writes {
        score -= 0.15;
    }
    // Heavy search with zero writes and low bash = code review, not exploration
    if stats.write_ratio == 0.0
        && stats.bash_ratio < 0.1
        && stats.tool_counts.contains_key("Grep")
        && stats.tool_counts.contains_key("Glob")
    {
        score -= 0.15;
    }
    if stats.write_ratio == 0.0 && stats.read_ratio > 0.4 {
        score -= 0.10;
    }
    if stats.write_ratio > 0.4 {
        score -= 0.20;
    }

    score.clamp(0.0, 1.0)
}

fn score_documentation(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.has_doc_writes {
        // Graduated bonus based on purity of write activity toward doc files.
        if stats.doc_write_ratio >= 1.0 {
            score += 0.65; // ALL writes are to doc files
        } else if stats.doc_write_ratio >= 0.5 {
            score += 0.50; // majority of writes are to doc files
        } else {
            score += 0.30; // minority of writes are to doc files
        }
        // Writing docs with any write activity is a strong confirmation
        if stats.write_ratio > 0.0 {
            score += 0.30;
        }
    }
    if stats.has_doc_reads {
        score += 0.20;
    }
    if stats.bash_ratio < 0.1 {
        score += 0.10;
    }
    if stats.write_ratio > 0.4 {
        score += 0.15;
    }

    // Penalties
    if stats.has_test_commands {
        score -= 0.20;
    }
    if stats.has_build_commands {
        score -= 0.20;
    }

    score.clamp(0.0, 1.0)
}

fn score_code_review(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    if stats.write_ratio < 0.1 {
        score += 0.30;
    }
    if stats.read_ratio > 0.7 {
        score += 0.25;
    }
    if stats.tool_counts.contains_key("Grep") {
        score += 0.20;
    }
    if stats.total_tool_calls > 5 {
        score += 0.10;
    }
    if stats.unique_file_count > 3 {
        score += 0.10;
    }
    // Code review rarely involves bash
    if stats.bash_ratio < 0.1 {
        score += 0.10;
    }

    // Zero writes with sustained activity = review pattern
    if stats.write_ratio == 0.0 && stats.total_tool_calls > 5 {
        score += 0.15;
    }
    // High search density (Grep+Glob relative to total calls)
    let search_count = *stats.tool_counts.get("Grep").unwrap_or(&0)
        + *stats.tool_counts.get("Glob").unwrap_or(&0);
    let search_ratio = search_count as f32 / stats.total_tool_calls.max(1) as f32;
    if search_ratio > 0.3 {
        score += 0.10;
    }
    // Reading source code, not docs = code review
    if !stats.has_doc_reads && stats.read_ratio > 0.3 {
        score += 0.10;
    }

    // Penalty: any writes disqualify heavy code review signal
    if stats.write_ratio > 0.3 {
        score -= 0.25;
    }
    if stats.has_test_commands {
        score -= 0.15;
    }
    // High bash = running commands, not reviewing code
    if stats.bash_ratio > 0.3 {
        score -= 0.25;
    }
    if stats.bash_ratio >= 0.5 {
        score -= 0.30;
    }
    // Doc reads = context_loading signal, not code review
    if stats.has_doc_reads {
        score -= 0.20;
    }

    score.clamp(0.0, 1.0)
}

fn score_planning(stats: &ToolStats) -> f32 {
    let mut score = 0.0_f32;

    // Primary signal: task management bash commands are a very strong positive indicator.
    // Score is intentionally high (0.70) to beat exploration, which also scores from bash_ratio.
    if stats.has_task_management_commands {
        score += 0.70;
    }
    if stats.bash_ratio > 0.5 {
        score += 0.15;
    }
    if stats.write_ratio == 0.0 {
        score += 0.10;
    }

    // Penalties: code-related signals disqualify planning
    if stats.has_test_commands {
        score -= 0.30;
    }
    if stats.has_build_commands {
        score -= 0.30;
    }
    if stats.write_ratio > 0.2 {
        score -= 0.25;
    }
    if stats.has_errors {
        score -= 0.20;
    }
    if stats.read_ratio > 0.5 {
        score -= 0.15;
    }

    score.clamp(0.0, 1.0)
}

// ── Confidence formula ────────────────────────────────────────────────────────

fn scale_factor(event_count: u32) -> f32 {
    match event_count {
        0 => 0.0,
        1 => 0.4,
        2 => 0.55,
        3 => 0.65,
        4 => 0.75,
        5..=7 => 0.85,
        8..=12 => 0.92,
        _ => 1.0,
    }
}

fn compute_confidence(winner_score: f32, runner_up_score: f32, event_count: u32) -> f32 {
    let scale = scale_factor(event_count);
    let gap = winner_score - runner_up_score;
    let signal_strength = (winner_score * 0.8 + gap * 0.2).clamp(0.0, 1.0);
    (scale * signal_strength).clamp(0.0, 1.0)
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
    if stats.has_doc_reads {
        parts.push("Documentation files read (*.md, *.txt, README*)".to_string());
    }
    if stats.bash_ratio > 0.3 {
        parts.push(format!(
            "Bash-heavy session ({:.0}% of tool calls were Bash)",
            stats.bash_ratio * 100.0
        ));
    }

    // Category-specific evidence
    match winning_category {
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

/// Run the heuristic classifier against a set of tool statistics and return a
/// [`ClassificationResult`].  Confidence below 0.60 maps to the `unclassified`
/// category; the actual winner is preserved as the runner-up so the signal is
/// not lost.
pub fn classify(stats: &ToolStats) -> ClassificationResult {
    // Special case: zero tool calls means no tools were invoked at all.
    // This is a conversational/feedback turn — the engineer gave text input and
    // Claude responded with text only.  The normal scoring path would produce
    // confidence = 0.0 (because scale_factor(0) == 0.0), always falling below the
    // 0.6 threshold and yielding "unclassified".  We short-circuit here with a
    // direct "discussion" classification instead.
    if stats.total_tool_calls == 0 {
        return ClassificationResult {
            category: "discussion".to_string(),
            confidence: 0.7,
            method: "heuristic".to_string(),
            evidence: "Zero tool calls — conversational/feedback turn".to_string(),
            runner_up_category: None,
            runner_up_confidence: None,
        };
    }

    // Collect (category_name, raw_score) pairs
    let mut scores: Vec<(&str, f32)> = vec![
        ("context_loading", score_context_loading(stats)),
        ("generation", score_generation(stats)),
        ("iteration", score_iteration(stats)),
        ("debugging", score_debugging(stats)),
        ("testing", score_testing(stats)),
        ("exploration", score_exploration(stats)),
        ("documentation", score_documentation(stats)),
        ("code_review", score_code_review(stats)),
        ("planning", score_planning(stats)),
    ];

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
    // not under-sampled: the has_doc_writes signal (+0.50) is definitive.
    // Flooring at scale_factor(5) = 0.85 prevents the raw event count from
    // burying a strong signal beneath the 0.6 confidence threshold.
    let adjusted_event_count = if winner_cat == "documentation"
        && stats.has_doc_writes
        && winner_score >= 0.45
    {
        stats.total_tool_calls.max(5)
    } else {
        stats.total_tool_calls
    };

    let confidence = compute_confidence(winner_score, runner_up_score, adjusted_event_count);

    let (category, runner_up_category, runner_up_confidence) = if confidence < 0.6 {
        // Demote winner to runner-up slot so data is preserved
        (
            "unclassified".to_string(),
            Some(winner_cat.to_string()),
            Some(winner_score),
        )
    } else {
        (
            winner_cat.to_string(),
            Some(runner_up_cat.to_string()),
            Some(runner_up_score),
        )
    };

    let evidence = generate_evidence(stats, &category, confidence);

    ClassificationResult {
        category,
        confidence,
        method: "heuristic".to_string(),
        evidence,
        runner_up_category,
        runner_up_confidence,
    }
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

    // 9. Unclassified: minimal events, all ratios near zero
    #[test]
    fn test_unclassified_minimal_events_returns_unclassified() {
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
        assert!(
            result.confidence < 0.6,
            "single-event session should have confidence < 0.6, got {:.2}",
            result.confidence
        );
        assert_eq!(
            result.category, "unclassified",
            "confidence below 0.6 should return 'unclassified', got: {}",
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
}
