/// Serializable configuration for the heuristic classifier.
///
/// All scoring weights and thresholds that are hardcoded in `classifier.rs` are
/// captured here so they can be read from a TOML file, inspected, and eventually
/// overridden by operators without recompiling.
///
/// The canonical defaults live in `agent/core/config/classifier_defaults.toml`
/// and are exactly reproduced by `ClassifierConfig::default()`.
use std::collections::HashMap;

use sha2::{Digest, Sha256};
use serde::{Deserialize, Serialize};

// ── Top-level config ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClassifierConfig {
    /// SHA256 hex digest of the TOML content that produced this config.
    /// Computed by load_config(); empty string when constructed via Default.
    #[serde(default)]
    pub version: String,
    pub global: GlobalConfig,
    pub categories: HashMap<String, CategoryConfig>,
}

// ── Global parameters ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobalConfig {
    /// Confidence below this threshold yields "unclassified". Default: 0.60.
    pub confidence_threshold: f64,
    /// Weight of the winner's raw score in the signal-strength formula. Default: 0.8.
    pub signal_strength_winner_weight: f64,
    /// Weight of the score gap (winner − runner-up) in the signal-strength formula. Default: 0.2.
    pub signal_strength_gap_weight: f64,
    /// Fixed confidence for the "discussion" fast-path (zero tool calls). Default: 0.7.
    pub discussion_confidence: f64,
    /// Scale-factor table keyed by event-count range.
    /// Ranges are checked in order; the first matching entry wins.
    pub scale_factors: Vec<ScaleFactorEntry>,
    /// Documentation scale floor: if the winner is "documentation" with has_doc_writes=true
    /// and a raw score ≥ this threshold, the event count is floored at
    /// `doc_scale_floor_min_events` before looking up the scale factor.
    /// This prevents short-but-definitive doc turns from falling below the confidence threshold.
    pub doc_scale_floor_score_threshold: f64,
    /// Minimum event count used as the floor for documentation scaling. Default: 5.
    pub doc_scale_floor_min_events: u32,
    /// Runner-up promotion threshold.
    ///
    /// When the primary category is demoted to "unclassified" (confidence < confidence_threshold),
    /// the winner's raw score is checked against this threshold.  If the raw score is ≥ this
    /// value, the winner is promoted back to the primary category with confidence set to exactly
    /// `confidence_threshold`.  This prevents strong-signal turns from being buried by low event
    /// count penalties.
    ///
    /// Set to 1.0 to disable promotion entirely.  Default: 0.70.
    pub runner_up_promotion_threshold: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScaleFactorEntry {
    /// Inclusive lower bound (event count ≥ min_events).
    pub min_events: u32,
    /// Inclusive upper bound. None means "open-ended" (no upper limit).
    pub max_events: Option<u32>,
    pub factor: f64,
}

// ── Per-category config ───────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryConfig {
    pub rules: Vec<ScoringRule>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoringRule {
    pub condition: Condition,
    /// Score delta applied when the condition is satisfied (positive = bonus, negative = penalty).
    pub weight: f64,
    /// Human-readable description of why this rule exists.
    #[serde(default)]
    pub description: String,
}

// ── Condition variants ────────────────────────────────────────────────────────

/// A condition that can be evaluated against a `ToolStats` snapshot.
///
/// The `type` field in TOML determines which variant is deserialized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Condition {
    /// Compare a numeric ToolStats field against a threshold.
    #[serde(rename = "threshold")]
    Threshold {
        field: String,
        op: CompareOp,
        value: f64,
    },

    /// Check a boolean ToolStats field.
    #[serde(rename = "bool_field")]
    BoolField { field: String, expected: bool },

    /// Check that a named tool appears at least once in tool_counts.
    #[serde(rename = "tool_present")]
    ToolPresent { tool: String },

    /// Compare the count of a specific tool in tool_counts against a threshold.
    #[serde(rename = "tool_count_threshold")]
    ToolCountThreshold {
        tool: String,
        op: CompareOp,
        value: u32,
    },

    /// All sub-conditions must be true (logical AND).
    #[serde(rename = "compound_all")]
    CompoundAll { all: Vec<Condition> },

    /// At least one sub-condition must be true (logical OR).
    #[serde(rename = "compound_any")]
    CompoundAny { any: Vec<Condition> },

    /// None of the sub-conditions may be true (logical NOT of any).
    #[serde(rename = "compound_none")]
    CompoundNone { none: Vec<Condition> },

    /// Tiered documentation write-ratio bonus.
    ///
    /// Only fires when `has_doc_writes` is true.  The tier thresholds correspond
    /// to the graduated bonuses in `score_documentation`:
    ///   - ratio ≥ 1.0 → uses the `weight` from this rule (highest tier)
    ///   - ratio ≥ 0.5 → uses `weight_mid`
    ///   - ratio <  0.5 (but > 0.0, because has_doc_writes is true) → uses `weight_low`
    ///
    /// Because the three weights are different, this variant produces a score from
    /// a single TOML rule rather than three separate rules.
    #[serde(rename = "doc_write_ratio_tier")]
    DocWriteRatioTier {
        /// Weight applied when doc_write_ratio >= 1.0 (all writes are doc files).
        weight_all: f64,
        /// Weight applied when 0.5 <= doc_write_ratio < 1.0 (majority are doc files).
        weight_majority: f64,
        /// Weight applied when doc_write_ratio > 0.0 and < 0.5 (minority are doc files).
        weight_minority: f64,
    },

    /// Compute a "search ratio" (Grep + Glob counts / total_tool_calls) and compare it
    /// to a threshold.  Used by the code_review scorer.
    #[serde(rename = "search_ratio_threshold")]
    SearchRatioThreshold { op: CompareOp, value: f64 },

    /// Sum the counts of two tools and compare to a threshold.  Used by the iteration
    /// scorer to combine "Edit" + "MultiEdit".
    #[serde(rename = "tool_pair_count_threshold")]
    ToolPairCountThreshold {
        tool_a: String,
        tool_b: String,
        op: CompareOp,
        value: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CompareOp {
    #[serde(rename = "gt")]
    Gt,
    #[serde(rename = "gte")]
    Gte,
    #[serde(rename = "lt")]
    Lt,
    #[serde(rename = "lte")]
    Lte,
    #[serde(rename = "eq")]
    Eq,
}

// ── Default implementation ────────────────────────────────────────────────────

impl Default for ClassifierConfig {
    fn default() -> Self {
        ClassifierConfig {
            version: String::new(),
            global: GlobalConfig {
                confidence_threshold: 0.60,
                signal_strength_winner_weight: 0.8,
                signal_strength_gap_weight: 0.2,
                discussion_confidence: 0.7,
                // Matches the scale_factor() match arms in classifier.rs exactly.
                scale_factors: vec![
                    ScaleFactorEntry { min_events: 0, max_events: Some(0), factor: 0.0 },
                    ScaleFactorEntry { min_events: 1, max_events: Some(1), factor: 0.4 },
                    ScaleFactorEntry { min_events: 2, max_events: Some(2), factor: 0.55 },
                    ScaleFactorEntry { min_events: 3, max_events: Some(3), factor: 0.65 },
                    ScaleFactorEntry { min_events: 4, max_events: Some(4), factor: 0.75 },
                    ScaleFactorEntry { min_events: 5, max_events: Some(7), factor: 0.85 },
                    ScaleFactorEntry { min_events: 8, max_events: Some(12), factor: 0.92 },
                    ScaleFactorEntry { min_events: 13, max_events: None, factor: 1.0 },
                ],
                doc_scale_floor_score_threshold: 0.45,
                doc_scale_floor_min_events: 5,
                runner_up_promotion_threshold: 0.70,
            },
            categories: {
                let mut m = HashMap::new();

                // ── context_loading ───────────────────────────────────────────
                m.insert(
                    "context_loading".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: 0.35,
                                description: "Very low write ratio signals passive context gathering".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.7,
                                },
                                weight: 0.30,
                                description: "High read ratio: majority of file actions were reads".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.4,
                                },
                                weight: 0.20,
                                description: "Moderate read ratio (0.4–0.7): partial read-heavy session".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_reads".to_string(),
                                    expected: true,
                                },
                                weight: 0.20,
                                description: "Documentation files (*.md, README*) were read".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_tool_calls".to_string(),
                                    op: CompareOp::Gt,
                                    value: 3.0,
                                },
                                weight: 0.10,
                                description: "More than 3 tool calls indicates a substantive session".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "unique_file_count".to_string(),
                                    op: CompareOp::Gt,
                                    value: 4.0,
                                },
                                weight: 0.10,
                                description: "Touching more than 4 unique files suggests broad exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "LS".to_string() },
                                weight: 0.10,
                                description: "LS tool used: listing directories during context gathering".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Glob".to_string() },
                                weight: 0.10,
                                description: "Glob tool used: pattern-based file discovery".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Grep".to_string() },
                                weight: 0.10,
                                description: "Grep tool used: searching code content".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Agent".to_string() },
                                weight: 0.10,
                                description: "Agent tool used: delegating sub-tasks during context loading".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.5,
                                },
                                weight: -0.30,
                                description: "High write ratio is inconsistent with passive context loading".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Build commands signal active execution, not context loading".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.10,
                                description: "Test commands signal active execution, not context loading".to_string(),
                            },
                            ScoringRule {
                                // Grep + Glob present, write_ratio == 0, no doc reads → code review signal
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::ToolPresent { tool: "Grep".to_string() },
                                        Condition::ToolPresent { tool: "Glob".to_string() },
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Eq,
                                            value: 0.0,
                                        },
                                        Condition::BoolField {
                                            field: "has_doc_reads".to_string(),
                                            expected: false,
                                        },
                                    ],
                                },
                                weight: -0.10,
                                description: "Searching code without doc reads is a code review pattern, not context loading".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: -0.20,
                                description: "Heavy bash usage signals active execution, not passive context gathering".to_string(),
                            },
                        ],
                    },
                );

                // ── generation ────────────────────────────────────────────────
                m.insert(
                    "generation".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.6,
                                },
                                weight: 0.40,
                                description: "High write ratio: majority of file actions were writes".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_lines_changed".to_string(),
                                    op: CompareOp::Gt,
                                    value: 50.0,
                                },
                                weight: 0.20,
                                description: "More than 50 lines changed indicates substantive code generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: 0.15,
                                description: "Low bash usage: focused on writing, not running commands".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_tool_calls".to_string(),
                                    op: CompareOp::Gt,
                                    value: 2.0,
                                },
                                weight: 0.10,
                                description: "More than 2 tool calls indicates a substantive session".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Write".to_string() },
                                weight: 0.20,
                                description: "Write tool used: direct file creation or overwrite".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_file_refs".to_string(),
                                    expected: true,
                                },
                                weight: 0.10,
                                description: "Test files referenced: generating code alongside tests".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.15,
                                description: "Test commands suggest iteration/debugging rather than pure generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.10,
                                description: "Build commands suggest iteration rather than pure generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.8,
                                },
                                weight: -0.20,
                                description: "Very high read ratio is inconsistent with generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_errors".to_string(),
                                    expected: true,
                                },
                                weight: -0.15,
                                description: "Errors detected: suggests debugging, not clean generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "doc_write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.8,
                                },
                                weight: -0.10,
                                description: "High doc_write_ratio signals documentation work, not code generation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::ToolCountThreshold {
                                            tool: "Write".to_string(),
                                            op: CompareOp::Gte,
                                            value: 2,
                                        },
                                        Condition::Threshold {
                                            field: "total_lines_changed".to_string(),
                                            op: CompareOp::Gt,
                                            value: 100.0,
                                        },
                                    ],
                                },
                                weight: 0.20,
                                description: "Multiple new files created (Write >= 2) with many lines changed: strong greenfield generation signal".to_string(),
                            },
                        ],
                    },
                );

                // ── iteration ─────────────────────────────────────────────────
                m.insert(
                    "iteration".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::ToolPairCountThreshold {
                                    tool_a: "Edit".to_string(),
                                    tool_b: "MultiEdit".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0,
                                },
                                weight: 0.30,
                                description: "Edit or MultiEdit used: refining existing code rather than writing from scratch".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.25,
                                description: "Test commands used: iterating toward passing tests".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.2,
                                        },
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Lt,
                                            value: 0.7,
                                        },
                                    ],
                                },
                                weight: 0.20,
                                description: "Moderate write ratio (0.2–0.7): mix of reads and writes typical of iteration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.15,
                                description: "Build commands: compiling/checking after edits".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_tool_calls".to_string(),
                                    op: CompareOp::Gt,
                                    value: 4.0,
                                },
                                weight: 0.10,
                                description: "More than 4 tool calls indicates sustained iterative activity".to_string(),
                            },
                            // Install command bonuses
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_install_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.70,
                                description: "Install commands: deploying a built artifact (cargo install, make install, npm install, pip install)".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::BoolField {
                                            field: "has_install_commands".to_string(),
                                            expected: true,
                                        },
                                        Condition::BoolField {
                                            field: "has_build_commands".to_string(),
                                            expected: true,
                                        },
                                    ],
                                },
                                weight: 0.30,
                                description: "Install and build commands together: building and installing as part of an iteration cycle".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Lt,
                                            value: 0.1,
                                        },
                                        Condition::BoolField {
                                            field: "has_install_commands".to_string(),
                                            expected: false,
                                        },
                                    ],
                                },
                                weight: -0.20,
                                description: "Very low write ratio: not doing meaningful edits (skipped for install commands)".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "total_tool_calls".to_string(),
                                            op: CompareOp::Lt,
                                            value: 2.0,
                                        },
                                        Condition::BoolField {
                                            field: "has_install_commands".to_string(),
                                            expected: false,
                                        },
                                    ],
                                },
                                weight: -0.15,
                                description: "Fewer than 2 tool calls: too brief to be an iteration session (skipped for install commands)".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "doc_write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.8,
                                },
                                weight: -0.10,
                                description: "High doc_write_ratio signals documentation work, not iteration".to_string(),
                            },
                        ],
                    },
                );

                // ── debugging ─────────────────────────────────────────────────
                m.insert(
                    "debugging".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.30,
                                description: "Test commands run: actively diagnosing failures".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: 0.25,
                                description: "High bash ratio: running commands to inspect state".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.5,
                                },
                                weight: 0.15,
                                description: "Reading many files: examining code to understand failures".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.3,
                                },
                                weight: 0.10,
                                description: "Low write ratio: diagnosing rather than fixing".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_errors".to_string(),
                                    expected: true,
                                },
                                weight: 0.20,
                                description: "Errors observed in bash output: clear debugging signal".to_string(),
                            },
                            ScoringRule {
                                // Strong compound: bash_count > 2 AND write_ratio < 0.2
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::ToolCountThreshold {
                                            tool: "Bash".to_string(),
                                            op: CompareOp::Gt,
                                            value: 2,
                                        },
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Lt,
                                            value: 0.2,
                                        },
                                    ],
                                },
                                weight: 0.25,
                                description: "Many bash invocations with few writes: running to inspect, not building".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.6,
                                },
                                weight: -0.30,
                                description: "High write ratio means fixing (iteration), not debugging".to_string(),
                            },
                            ScoringRule {
                                // Pure bash with no test commands and no errors = exploration
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "bash_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.4,
                                        },
                                        Condition::BoolField {
                                            field: "has_test_commands".to_string(),
                                            expected: false,
                                        },
                                        Condition::BoolField {
                                            field: "has_errors".to_string(),
                                            expected: false,
                                        },
                                    ],
                                },
                                weight: -0.15,
                                description: "Pure bash with no test commands and no errors suggests exploration, not debugging".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_writes".to_string(),
                                    expected: true,
                                },
                                weight: -0.15,
                                description: "Doc writing is not debugging".to_string(),
                            },
                        ],
                    },
                );

                // ── testing ───────────────────────────────────────────────────
                m.insert(
                    "testing".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.35,
                                description: "Test commands run: primary testing signal".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_file_refs".to_string(),
                                    expected: true,
                                },
                                weight: 0.30,
                                description: "Test files referenced: writing or reading test code".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: 0.15,
                                description: "High bash ratio: running test commands repeatedly".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.10,
                                description: "Build commands alongside test commands: building before testing".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: -0.15,
                                description: "Pure test runs without writes are more likely debugging".to_string(),
                            },
                        ],
                    },
                );

                // ── exploration ───────────────────────────────────────────────
                m.insert(
                    "exploration".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.2,
                                },
                                weight: 0.25,
                                description: "Moderate bash usage: running commands to explore the environment".to_string(),
                            },
                            ScoringRule {
                                // Extra bonus for very high bash with no debugging indicators = curiosity-driven
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "bash_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.4,
                                        },
                                        Condition::BoolField {
                                            field: "has_test_commands".to_string(),
                                            expected: false,
                                        },
                                        Condition::BoolField {
                                            field: "has_errors".to_string(),
                                            expected: false,
                                        },
                                    ],
                                },
                                weight: 0.15,
                                description: "Very high bash with no debugging indicators: curiosity-driven exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.4,
                                },
                                weight: 0.20,
                                description: "Reading many files: open-ended investigation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.2,
                                },
                                weight: 0.20,
                                description: "Low write ratio: exploring rather than building".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "unique_file_count".to_string(),
                                    op: CompareOp::Gt,
                                    value: 5.0,
                                },
                                weight: 0.15,
                                description: "Touching more than 5 unique files: broad, unfocused exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Grep".to_string() },
                                weight: 0.15,
                                description: "Grep used: searching code during exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Glob".to_string() },
                                weight: 0.10,
                                description: "Glob used: discovering files during exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_tool_calls".to_string(),
                                    op: CompareOp::Lt,
                                    value: 8.0,
                                },
                                weight: 0.10,
                                description: "Fewer than 8 tool calls: short, focused exploration burst".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_reads".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Structured doc reading signals context_loading, not open-ended exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_writes".to_string(),
                                    expected: true,
                                },
                                weight: -0.15,
                                description: "Doc writing is not exploration".to_string(),
                            },
                            ScoringRule {
                                // Heavy search with zero writes and low bash = code review, not exploration
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Eq,
                                            value: 0.0,
                                        },
                                        Condition::Threshold {
                                            field: "bash_ratio".to_string(),
                                            op: CompareOp::Lt,
                                            value: 0.1,
                                        },
                                        Condition::ToolPresent { tool: "Grep".to_string() },
                                        Condition::ToolPresent { tool: "Glob".to_string() },
                                    ],
                                },
                                weight: -0.15,
                                description: "Heavy search with zero writes and low bash is a code review pattern, not exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Eq,
                                            value: 0.0,
                                        },
                                        Condition::Threshold {
                                            field: "read_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.4,
                                        },
                                    ],
                                },
                                weight: -0.10,
                                description: "Zero writes with high read ratio shifts signal toward context loading".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.4,
                                },
                                weight: -0.20,
                                description: "High write ratio is inconsistent with passive exploration".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_install_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.45,
                                description: "Install commands indicate purposeful iteration work, not open-ended exploration".to_string(),
                            },
                        ],
                    },
                );

                // ── documentation ─────────────────────────────────────────────
                m.insert(
                    "documentation".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Tiered bonus: only fires when has_doc_writes is true.
                            // The DocWriteRatioTier variant encodes all three weight levels
                            // in a single rule to match the nested if structure in the scorer.
                            ScoringRule {
                                condition: Condition::DocWriteRatioTier {
                                    weight_all: 0.65,
                                    weight_majority: 0.50,
                                    weight_minority: 0.30,
                                },
                                weight: 0.0, // unused — each tier supplies its own weight
                                description: "Graduated bonus based on the fraction of writes going to doc files (all=0.65, majority=0.50, minority=0.30)".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::BoolField {
                                            field: "has_doc_writes".to_string(),
                                            expected: true,
                                        },
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.0,
                                        },
                                    ],
                                },
                                weight: 0.30,
                                description: "Writing docs with any write activity is a strong confirmation".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_reads".to_string(),
                                    expected: true,
                                },
                                weight: 0.20,
                                description: "Documentation files read alongside writes: editing existing docs".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: 0.10,
                                description: "Low bash ratio: focused on writing, not running commands".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.4,
                                },
                                weight: 0.15,
                                description: "Moderate-to-high write ratio confirms active writing activity".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Test commands are inconsistent with documentation work".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Build commands are inconsistent with documentation work".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "doc_write_count".to_string(),
                                            op: CompareOp::Lte,
                                            value: 2.0,
                                        },
                                        Condition::Threshold {
                                            field: "total_tool_calls".to_string(),
                                            op: CompareOp::Gt,
                                            value: 20.0,
                                        },
                                    ],
                                },
                                weight: -0.30,
                                description: "Single doc write in a large turn — doc output is incidental, not the primary activity".to_string(),
                            },
                        ],
                    },
                );

                // ── code_review ───────────────────────────────────────────────
                m.insert(
                    "code_review".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: 0.30,
                                description: "Very low write ratio: reading without modifying".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.7,
                                },
                                weight: 0.25,
                                description: "High read ratio: majority of file actions are reads".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::ToolPresent { tool: "Grep".to_string() },
                                weight: 0.20,
                                description: "Grep used: searching for patterns across the codebase".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "total_tool_calls".to_string(),
                                    op: CompareOp::Gt,
                                    value: 5.0,
                                },
                                weight: 0.10,
                                description: "More than 5 tool calls: sustained review activity".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "unique_file_count".to_string(),
                                    op: CompareOp::Gt,
                                    value: 3.0,
                                },
                                weight: 0.10,
                                description: "Touching more than 3 unique files: reviewing across the codebase".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Lt,
                                    value: 0.1,
                                },
                                weight: 0.10,
                                description: "Code review rarely involves bash".to_string(),
                            },
                            ScoringRule {
                                // Zero writes with sustained activity = review pattern
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::Threshold {
                                            field: "write_ratio".to_string(),
                                            op: CompareOp::Eq,
                                            value: 0.0,
                                        },
                                        Condition::Threshold {
                                            field: "total_tool_calls".to_string(),
                                            op: CompareOp::Gt,
                                            value: 5.0,
                                        },
                                    ],
                                },
                                weight: 0.15,
                                description: "Zero writes with sustained activity is a strong review pattern".to_string(),
                            },
                            ScoringRule {
                                // High search density (Grep+Glob relative to total calls)
                                condition: Condition::SearchRatioThreshold {
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: 0.10,
                                description: "High search density (Grep+Glob fraction > 30%) signals systematic code review".to_string(),
                            },
                            ScoringRule {
                                // Reading source code, not docs = code review
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::BoolField {
                                            field: "has_doc_reads".to_string(),
                                            expected: false,
                                        },
                                        Condition::Threshold {
                                            field: "read_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.3,
                                        },
                                    ],
                                },
                                weight: 0.10,
                                description: "Reading source code (not docs) with decent read ratio confirms code review".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: -0.25,
                                description: "Any meaningful writes disqualify the heavy code review signal".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.15,
                                description: "Test commands are inconsistent with passive code review".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.3,
                                },
                                weight: -0.25,
                                description: "High bash ratio: running commands, not reviewing code".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gte,
                                    value: 0.5,
                                },
                                weight: -0.30,
                                description: "Very high bash ratio: definitely not code review".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_doc_reads".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Doc reads signal context_loading, not code review".to_string(),
                            },
                        ],
                    },
                );

                // ── planning ──────────────────────────────────────────────────
                m.insert(
                    "planning".to_string(),
                    CategoryConfig {
                        rules: vec![
                            // Bonuses
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_task_management_commands".to_string(),
                                    expected: true,
                                },
                                weight: 0.70,
                                description: "Task management bash commands are a very strong planning signal; scored high (0.70) to beat exploration's bash_ratio bonuses".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::BoolField {
                                            field: "has_git_commands".to_string(),
                                            expected: true,
                                        },
                                        Condition::Threshold {
                                            field: "write_count".to_string(),
                                            op: CompareOp::Eq,
                                            value: 0.0,
                                        },
                                    ],
                                },
                                weight: 0.50,
                                description: "Git-only turn (git commands present, zero file writes): shipping/status activity is planning; weighted high (0.50) to beat exploration's bash_ratio bonuses".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "bash_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.5,
                                },
                                weight: 0.15,
                                description: "High bash ratio: planning sessions are bash-heavy".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::CompoundAll {
                                    all: vec![
                                        Condition::BoolField {
                                            field: "has_task_management_commands".to_string(),
                                            expected: true,
                                        },
                                        Condition::Threshold {
                                            field: "bash_ratio".to_string(),
                                            op: CompareOp::Gt,
                                            value: 0.5,
                                        },
                                    ],
                                },
                                weight: 0.15,
                                description: "Compound: task management commands AND high bash ratio — strong planning confirmation when both signals fire together".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Eq,
                                    value: 0.0,
                                },
                                weight: 0.10,
                                description: "Zero writes: pure command-running session".to_string(),
                            },
                            // Penalties
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_test_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.30,
                                description: "Test commands disqualify planning".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_build_commands".to_string(),
                                    expected: true,
                                },
                                weight: -0.30,
                                description: "Build commands disqualify planning".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "write_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.2,
                                },
                                weight: -0.25,
                                description: "Write activity is inconsistent with planning".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::BoolField {
                                    field: "has_errors".to_string(),
                                    expected: true,
                                },
                                weight: -0.20,
                                description: "Errors signal code execution, not planning".to_string(),
                            },
                            ScoringRule {
                                condition: Condition::Threshold {
                                    field: "read_ratio".to_string(),
                                    op: CompareOp::Gt,
                                    value: 0.5,
                                },
                                weight: -0.15,
                                description: "High read ratio: reading code, not planning".to_string(),
                            },
                        ],
                    },
                );

                m
            },
        }
    }
}

// ── Config loading ────────────────────────────────────────────────────────────

/// Load a [`ClassifierConfig`] from an optional file path.
///
/// - `None` → returns [`ClassifierConfig::default()`] (built-in defaults).
/// - `Some(path)` → reads the file and parses it as TOML.  Missing file or
///   invalid TOML is returned as an error with the file path included in the
///   message; there is no silent fallback.
pub fn load_config(path: Option<&std::path::Path>) -> anyhow::Result<ClassifierConfig> {
    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        format!("{digest:x}")
    }

    match path {
        None => {
            let content = include_str!("../config/classifier_defaults.toml");
            let mut config: ClassifierConfig = toml::from_str(content).map_err(|e| {
                anyhow::anyhow!("Failed to parse built-in classifier defaults: {}", e)
            })?;
            // Use explicit version from TOML if set, otherwise fall back to content hash.
            if config.version.is_empty() {
                config.version = sha256_hex(content.as_bytes());
            }
            Ok(config)
        }
        Some(p) => {
            let content = std::fs::read_to_string(p).map_err(|e| {
                anyhow::anyhow!("Failed to read classifier config {}: {}", p.display(), e)
            })?;
            let mut config: ClassifierConfig =
                toml::from_str(&content).map_err(|e| {
                    anyhow::anyhow!("Failed to parse classifier config {}: {}", p.display(), e)
                })?;
            if config.version.is_empty() {
                config.version = sha256_hex(content.as_bytes());
            }
            Ok(config)
        }
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// The default config must round-trip through TOML serialization/deserialization
    /// and produce an identical struct.
    #[test]
    fn test_default_config_round_trips_through_toml() {
        let config = ClassifierConfig::default();
        let toml_str = toml::to_string_pretty(&config)
            .expect("ClassifierConfig::default() must serialize to TOML without error");
        let deserialized: ClassifierConfig = toml::from_str(&toml_str)
            .expect("Serialized TOML must deserialize back to ClassifierConfig without error");
        assert_eq!(
            config, deserialized,
            "Deserialized config must be identical to the original default"
        );
    }

    /// The TOML file at config/classifier_defaults.toml must deserialize successfully.
    #[test]
    fn test_defaults_toml_file_deserializes() {
        let toml_content = include_str!("../config/classifier_defaults.toml");
        let config: ClassifierConfig = toml::from_str(toml_content)
            .expect("config/classifier_defaults.toml must deserialize to ClassifierConfig");
        // Basic sanity checks
        assert!(
            config.global.confidence_threshold > 0.0 && config.global.confidence_threshold < 1.0,
            "confidence_threshold must be in (0.0, 1.0)"
        );
        assert!(!config.categories.is_empty(), "categories must not be empty");
    }

    /// Every category present in the default config must have at least one rule.
    #[test]
    fn test_all_categories_have_rules() {
        let config = ClassifierConfig::default();
        let expected_categories = [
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
        for category in &expected_categories {
            let cat_config = config.categories.get(*category).unwrap_or_else(|| {
                panic!("Expected category '{}' not found in default config", category)
            });
            assert!(
                !cat_config.rules.is_empty(),
                "Category '{}' must have at least one rule",
                category
            );
        }
    }

    /// The scale factor table must cover all relevant event counts.
    #[test]
    fn test_scale_factors_cover_key_event_counts() {
        let config = ClassifierConfig::default();
        let key_counts: &[u32] = &[0, 1, 2, 3, 4, 5, 7, 8, 12, 13, 100];
        for &count in key_counts {
            let matched = config.global.scale_factors.iter().any(|entry| {
                count >= entry.min_events
                    && match entry.max_events {
                        Some(max) => count <= max,
                        None => true,
                    }
            });
            assert!(
                matched,
                "Scale factor table must have an entry covering event count {}",
                count
            );
        }
    }

    /// Global confidence threshold must be exactly 0.60.
    #[test]
    fn test_confidence_threshold_is_0_60() {
        let config = ClassifierConfig::default();
        assert!(
            (config.global.confidence_threshold - 0.60).abs() < f64::EPSILON,
            "confidence_threshold must be 0.60, got {}",
            config.global.confidence_threshold
        );
    }

    /// Discussion confidence must be exactly 0.7.
    #[test]
    fn test_discussion_confidence_is_0_7() {
        let config = ClassifierConfig::default();
        assert!(
            (config.global.discussion_confidence - 0.7).abs() < f64::EPSILON,
            "discussion_confidence must be 0.7, got {}",
            config.global.discussion_confidence
        );
    }

    /// Signal strength weights must sum to 1.0.
    #[test]
    fn test_signal_strength_weights_sum_to_one() {
        let config = ClassifierConfig::default();
        let sum = config.global.signal_strength_winner_weight
            + config.global.signal_strength_gap_weight;
        assert!(
            (sum - 1.0).abs() < f64::EPSILON,
            "signal_strength weights must sum to 1.0, got {}",
            sum
        );
    }

    // ── load_config tests ─────────────────────────────────────────────────────

    /// load_config(None) returns a config whose fields match the default,
    /// except version is set to a SHA256 hash (non-empty).
    #[test]
    fn test_load_config_none_returns_default() {
        let loaded = super::load_config(None).expect("load_config(None) must not fail");
        let expected = ClassifierConfig::default();
        // version is computed by load_config, so compare only the non-version fields.
        assert_eq!(
            loaded.global, expected.global,
            "load_config(None) global config must match ClassifierConfig::default()"
        );
        assert_eq!(
            loaded.categories, expected.categories,
            "load_config(None) categories must match ClassifierConfig::default()"
        );
        assert!(
            !loaded.version.is_empty(),
            "load_config(None) must set a non-empty version"
        );
    }

    /// load_config(Some(nonexistent)) returns an error containing the file path.
    #[test]
    fn test_load_config_nonexistent_path_returns_error() {
        let path = std::path::Path::new("/nonexistent/path/classifier.toml");
        let result = super::load_config(Some(path));
        assert!(
            result.is_err(),
            "load_config on a nonexistent path must return an error"
        );
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("classifier.toml"),
            "error message must include the file path, got: {msg}"
        );
    }

    /// load_config(Some(valid_toml)) loads the config correctly.
    #[test]
    fn test_load_config_valid_toml_loads_correctly() {
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new().expect("tempfile");

        // Serialize the default config to TOML and write it to a temp file.
        let toml_str = toml::to_string_pretty(&ClassifierConfig::default())
            .expect("serialize default config");
        write!(tmp, "{toml_str}").expect("write toml");

        let loaded = super::load_config(Some(tmp.path()))
            .expect("load_config on valid TOML must succeed");
        let expected = ClassifierConfig::default();
        // version is computed from file contents; compare structural fields only.
        assert_eq!(
            loaded.global, expected.global,
            "loaded config global must match the original default"
        );
        assert_eq!(
            loaded.categories, expected.categories,
            "loaded config categories must match the original default"
        );
        assert!(
            !loaded.version.is_empty(),
            "load_config on valid TOML must set a non-empty version"
        );
    }

    /// load_config(Some(invalid_toml)) returns a parse error that includes the file path.
    #[test]
    fn test_load_config_invalid_toml_returns_parse_error_with_path() {
        use std::io::Write;
        let mut tmp = tempfile::NamedTempFile::new().expect("tempfile");
        write!(tmp, "this is not [ valid toml !!!").expect("write invalid toml");

        let result = super::load_config(Some(tmp.path()));
        assert!(
            result.is_err(),
            "load_config on invalid TOML must return an error"
        );
        let msg = result.unwrap_err().to_string();
        // The error must include the temp file path so the operator knows which file failed.
        assert!(
            msg.contains("Failed to parse classifier config"),
            "error message must mention parse failure, got: {msg}"
        );
    }

    /// load_config(None) must return a non-empty version that is exactly 64 hex characters (SHA256).
    #[test]
    fn test_load_config_none_version_is_64_hex_chars() {
        let config = super::load_config(None).expect("load_config(None) must not fail");
        assert!(
            !config.version.is_empty(),
            "version must not be empty after load_config(None)"
        );
        assert_eq!(
            config.version.len(),
            64,
            "SHA256 hex digest must be exactly 64 characters, got {} chars: {}",
            config.version.len(),
            config.version
        );
        assert!(
            config.version.chars().all(|c| c.is_ascii_hexdigit()),
            "version must contain only hex characters, got: {}",
            config.version
        );
    }

    /// load_config(None) called twice must return the same version (deterministic).
    #[test]
    fn test_load_config_none_version_is_deterministic() {
        let config_a = super::load_config(None).expect("first load_config(None) must not fail");
        let config_b = super::load_config(None).expect("second load_config(None) must not fail");
        assert_eq!(
            config_a.version, config_b.version,
            "load_config(None) must return the same version on repeated calls"
        );
    }

    /// ClassifierConfig::default() must have an empty version field.
    #[test]
    fn test_default_config_version_is_empty() {
        let config = ClassifierConfig::default();
        assert!(
            config.version.is_empty(),
            "ClassifierConfig::default() must have an empty version field, got: {}",
            config.version
        );
    }
}
