/// CoreAgent: orchestrates the full event submission pipeline.
///
/// Responsibilities:
/// 1. Initialize store and run migrations
/// 2. Load privacy guard from project directory
/// 3. Route each submitted event through the turn detector
/// 4. Run the heuristic classifier after each turn update
/// 5. Persist the classification result
/// 6. Honour pause/resume state
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::Mutex;

use crate::{
    classifier,
    classifier_config::{load_config, ClassifierConfig},
    privacy::PrivacyGuard,
    store::Store,
    turn_detector::{TurnAccumulator, TurnUpdate},
    types::CoreEvent,
};

// ── CoreAgent ────────────────────────────────────────────────────────────────

/// Orchestrates the full event submission pipeline.
///
/// `CoreAgent` is the single entry point for all agent operations.  The CLI,
/// adapters, and the delivery loop all go through this type.
pub struct CoreAgent {
    /// The accumulator holds both the store and the in-memory turn state.
    /// Wrapped in Arc<Mutex<…>> so the agent can be shared across async tasks.
    accumulator: Arc<Mutex<TurnAccumulator>>,
    privacy_guard: PrivacyGuard,
    data_dir: PathBuf,
    /// Classifier configuration loaded at construction time.
    /// Defaults to [`ClassifierConfig::default()`] when no path is provided.
    classifier_config: ClassifierConfig,
}

impl CoreAgent {
    /// Initialize the agent.  Creates the data directory if it does not exist,
    /// opens the SQLite store, runs migrations, and loads the privacy guard
    /// from the current working directory.  Uses the built-in default
    /// classifier configuration.
    pub async fn new(data_dir: PathBuf) -> Result<Self> {
        Self::with_project_dir(data_dir, None).await
    }

    /// Initialize with an explicit project directory for `.quarterdeck/ignore`.
    ///
    /// Falls back to the current working directory when `project_dir` is
    /// `None`.  Uses the built-in default classifier configuration.
    pub async fn with_project_dir(
        data_dir: PathBuf,
        project_dir: Option<PathBuf>,
    ) -> Result<Self> {
        Self::with_config(data_dir, project_dir, None).await
    }

    /// Initialize with an explicit project directory and an optional path to a
    /// TOML classifier config file.
    ///
    /// - `classifier_config_path = None` → built-in defaults.
    /// - `classifier_config_path = Some(path)` → loaded from file; missing or
    ///   invalid TOML is a hard error (no silent fallback).
    pub async fn with_config(
        data_dir: PathBuf,
        project_dir: Option<PathBuf>,
        classifier_config_path: Option<&Path>,
    ) -> Result<Self> {
        // Ensure the data directory exists.
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;

        let db_path = data_dir.join("agent.db");
        let store = Store::new(&db_path)
            .await
            .with_context(|| format!("opening store at {}", db_path.display()))?;

        let effective_project_dir = project_dir.unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        });

        let privacy_guard = PrivacyGuard::load(&effective_project_dir)
            .context("loading privacy guard")?;

        let classifier_config = load_config(classifier_config_path)
            .context("loading classifier config")?;

        if let Some(p) = classifier_config_path {
            tracing::info!("Using classifier config: {}", p.display());
        } else {
            tracing::debug!("Using default classifier config");
        }

        let accumulator = Arc::new(Mutex::new(TurnAccumulator::new(store)));

        Ok(Self { accumulator, privacy_guard, data_dir, classifier_config })
    }

    // ── Pipeline ──────────────────────────────────────────────────────────────

    /// Submit an event through the full pipeline.
    ///
    /// Pipeline steps:
    /// 1. Check pause state — silently drop when paused.
    /// 2. Apply privacy guard to file references in the event payload.
    /// 3. Process through the turn detector (event storage, session/turn
    ///    upserts, ToolStats computation, file reference storage, raw prompt
    ///    storage).
    /// 4. After a `TurnUpdated` or `TurnClosed` notification, fetch the turn's
    ///    current `ToolStats` and run the heuristic classifier.
    /// 5. Persist the classification result.
    pub async fn submit_event(&self, event: CoreEvent) -> Result<()> {
        // Step 1: pause check.
        if self.is_paused().await? {
            return Ok(());
        }

        // Step 2: apply privacy guard to file references in the payload.
        let event = filter_event_file_refs(event, &self.privacy_guard);

        // Steps 3-5: process through turn detector, then classify.
        let mut acc = self.accumulator.lock().await;
        let update = acc
            .process_event(&event)
            .await
            .context("processing event through turn detector")?;

        // Step 4+5: classify after TurnUpdated or TurnClosed.
        if let Some(TurnUpdate::TurnUpdated { turn_id } | TurnUpdate::TurnClosed { turn_id }) =
            &update
        {
            if let Some(turn) = acc.store().get_turn(turn_id).await.context("fetching turn")? {
                // Fetch the previous turn's heuristic classification for chain context.
                let prev_category: Option<String> = if turn.ordinal > 1 {
                    if let Some(prev_turn) = acc
                        .store()
                        .get_turn_by_session_and_ordinal(&turn.session_id, turn.ordinal - 1)
                        .await
                        .context("fetching previous turn for chain context")?
                    {
                        acc.store()
                            .get_classification_by_method_for_turn(&prev_turn.id, "heuristic")
                            .await
                            .context("fetching previous turn classification")?
                            .map(|c| c.category_id)
                    } else {
                        None
                    }
                } else {
                    None
                };

                let result = classifier::classify_with_context(
                    &turn.tool_stats,
                    &self.classifier_config,
                    prev_category.as_deref(),
                );

                let evidence_vec = vec![result.evidence.clone()];
                acc.store()
                    .upsert_classification(
                        turn_id,
                        &result.category,
                        result.confidence as f64,
                        &result.method,
                        result.runner_up_category.as_deref(),
                        result.runner_up_confidence.map(|c| c as f64),
                        &evidence_vec,
                        None,
                        Some(&self.classifier_config.version),
                    )
                    .await
                    .context("storing classification")?;
            }
        }

        Ok(())
    }

    // ── Pause / Resume ────────────────────────────────────────────────────────

    /// Pause capture.  Events submitted while paused are silently dropped.
    pub async fn pause(&self) -> Result<()> {
        let acc = self.accumulator.lock().await;
        acc.store().set_state("paused", "true").await.context("setting paused state")
    }

    /// Resume capture.
    pub async fn resume(&self) -> Result<()> {
        let acc = self.accumulator.lock().await;
        acc.store().set_state("paused", "false").await.context("clearing paused state")
    }

    /// Returns `true` if the agent is currently paused.
    pub async fn is_paused(&self) -> Result<bool> {
        let acc = self.accumulator.lock().await;
        let value = acc.store().get_state("paused").await.context("reading paused state")?;
        Ok(value.as_deref() == Some("true"))
    }

    // ── Accessors ─────────────────────────────────────────────────────────────

    /// Returns a reference to the underlying store for direct queries (CLI, UI).
    ///
    /// The returned guard holds the mutex for the duration of its lifetime.
    /// Callers should drop it promptly to avoid blocking the submit pipeline.
    pub fn store(&self) -> &Arc<Mutex<TurnAccumulator>> {
        &self.accumulator
    }

    /// Returns a reference to the data directory.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Return a copy of `event` with file references filtered by the privacy guard.
///
/// Only `PostToolUse` events carry file references; all other variants are
/// returned unchanged.
fn filter_event_file_refs(mut event: CoreEvent, guard: &PrivacyGuard) -> CoreEvent {
    use crate::types::CoreEventPayload;

    if let CoreEventPayload::PostToolUse(ref mut payload) = event.payload {
        let unfiltered = std::mem::take(&mut payload.file_references);
        payload.file_references = guard.filter_file_references(unfiltered);
    }
    event
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        CoreEventPayload, CoreEventType, FileAction, FileReference, PostToolUsePayload,
        PreCompactPayload, SessionEndPayload, SessionStartPayload, UserPromptSubmitPayload,
    };
    use chrono::Utc;

    // ── Helpers ───────────────────────────────────────────────────────────────

    async fn make_agent() -> CoreAgent {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().to_path_buf();
        // keep the TempDir alive for the duration of the agent; leak intentionally in tests.
        std::mem::forget(tmp);
        CoreAgent::new(path).await.expect("agent init")
    }

    fn session_start(key: &str) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionStart-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionStart,
            occurred_at: Utc::now(),
            payload: CoreEventPayload::SessionStart(SessionStartPayload { model: None }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn session_end(key: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-{offset_ms}"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: None }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn user_prompt(key: &str, text: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-{offset_ms}"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: text.to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn post_tool_use(key: &str, tool: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-PostToolUse-{tool}-{offset_ms}"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: tool.to_string(),
                tool_use_id: None,
                file_references: vec![],
                lines_added: None,
                lines_removed: None,
                bash_command: None,
                succeeded: true,
                has_errors: false,
                result_summary: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn post_tool_use_with_file(
        key: &str,
        tool: &str,
        path: &str,
        action: FileAction,
        offset_ms: i64,
    ) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!(
                "claude-code-{key}-PostToolUse-{tool}-{path}-{offset_ms}"
            ),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: tool.to_string(),
                tool_use_id: None,
                file_references: vec![FileReference {
                    path: path.to_string(),
                    action,
                    lines_changed: None,
                }],
                lines_added: None,
                lines_removed: None,
                bash_command: None,
                succeeded: true,
                has_errors: false,
                result_summary: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn bash_event(key: &str, cmd: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-PostToolUse-Bash-{offset_ms}"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: "Bash".to_string(),
                tool_use_id: None,
                file_references: vec![],
                lines_added: None,
                lines_removed: None,
                bash_command: Some(cmd.to_string()),
                succeeded: true,
                has_errors: false,
                result_summary: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    // ── Tests ─────────────────────────────────────────────────────────────────

    /// Full pipeline: SessionStart → UserPromptSubmit → PostToolUse(Read)×3 →
    /// PostToolUse(Write)×2 → SessionEnd.
    ///
    /// Verifies:
    /// - 1 session in store
    /// - 1 turn in store with ordinal=1
    /// - Classification exists for the turn with a valid category
    /// - File references exist
    /// - Raw prompt stored
    #[tokio::test]
    async fn test_full_pipeline_produces_session_turn_classification_and_file_refs() {
        let agent = make_agent().await;
        let key = "full-pipeline";

        let events = [
            session_start(key),
            user_prompt(key, "Help me read some files", 100),
            post_tool_use_with_file(key, "Read", "/src/main.rs", FileAction::Read, 200),
            post_tool_use_with_file(key, "Read", "/src/lib.rs", FileAction::Read, 300),
            post_tool_use_with_file(key, "Read", "/src/types.rs", FileAction::Read, 400),
            post_tool_use_with_file(key, "Write", "/src/main.rs", FileAction::Write, 500),
            post_tool_use_with_file(key, "Write", "/src/lib.rs", FileAction::Write, 600),
            session_end(key, 700),
        ];

        for event in events {
            agent.submit_event(event).await.expect("submit_event");
        }

        let acc = agent.accumulator.lock().await;

        let sessions = acc.store().list_sessions(10, 0).await.expect("list sessions");
        assert_eq!(sessions.len(), 1, "should have exactly 1 session");

        let turns = acc
            .store()
            .get_turns_for_session(&sessions[0].id)
            .await
            .expect("get turns");
        assert_eq!(turns.len(), 1, "should have exactly 1 turn");
        assert_eq!(turns[0].ordinal, 1, "turn ordinal should be 1");

        let turn_id = &turns[0].id;

        let classification = acc
            .store()
            .get_classification_for_turn(turn_id)
            .await
            .expect("get classification")
            .expect("classification should exist");

        let valid_categories = [
            "context_loading",
            "generation",
            "iteration",
            "debugging",
            "testing",
            "exploration",
            "documentation",
            "code_review",
            "unclassified",
        ];
        assert!(
            valid_categories.contains(&classification.category_id.as_str()),
            "classification category '{}' is not a valid category",
            classification.category_id
        );
        assert_eq!(classification.method, "heuristic");

        // Verify raw prompt stored.
        let prompt_count: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM raw_prompts WHERE turn_id = ?",
            turn_id
        )
        .fetch_one(acc.store().pool())
        .await
        .expect("count raw prompts");
        assert_eq!(prompt_count, 1, "raw prompt should be stored");

        // Verify file references exist.
        let ref_count: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM file_references WHERE turn_id = ?",
            turn_id
        )
        .fetch_one(acc.store().pool())
        .await
        .expect("count file refs");
        assert!(ref_count > 0, "file references should be stored");
    }

    /// Multiple turns: each turn gets its own classification, ordinals are sequential.
    #[tokio::test]
    async fn test_multiple_turns_each_classified_with_sequential_ordinals() {
        let agent = make_agent().await;
        let key = "multi-turn";

        let events = [
            session_start(key),
            // Turn 1
            user_prompt(key, "First prompt", 100),
            post_tool_use(key, "Read", 200),
            post_tool_use(key, "Read", 300),
            post_tool_use(key, "Read", 400),
            // Turn 2 (UserPromptSubmit closes turn 1)
            user_prompt(key, "Second prompt", 500),
            post_tool_use(key, "Write", 600),
            post_tool_use(key, "Write", 700),
            post_tool_use(key, "Write", 800),
            session_end(key, 900),
        ];

        for event in events {
            agent.submit_event(event).await.expect("submit_event");
        }

        let acc = agent.accumulator.lock().await;

        let sessions = acc.store().list_sessions(10, 0).await.expect("sessions");
        assert_eq!(sessions.len(), 1, "exactly 1 session");

        let turns = acc
            .store()
            .get_turns_for_session(&sessions[0].id)
            .await
            .expect("turns");
        assert_eq!(turns.len(), 2, "exactly 2 turns");
        assert_eq!(turns[0].ordinal, 1, "first turn ordinal = 1");
        assert_eq!(turns[1].ordinal, 2, "second turn ordinal = 2");

        // Both turns should have classifications.
        for turn in &turns {
            let c = acc
                .store()
                .get_classification_for_turn(&turn.id)
                .await
                .expect("get classification")
                .expect("classification should exist for each turn");
            assert_eq!(
                c.method, "heuristic",
                "turn {} should have heuristic classification",
                turn.ordinal
            );
        }
    }

    /// Pause drops submitted events; after resume events are stored normally.
    #[tokio::test]
    async fn test_pause_drops_events_resume_stores_them() {
        let agent = make_agent().await;
        let key = "pause-test";

        // Pause before submitting.
        agent.pause().await.expect("pause");
        assert!(agent.is_paused().await.expect("is_paused"), "should be paused");

        // Submit a full turn while paused — should be silently dropped.
        let paused_events = [
            session_start(key),
            user_prompt(key, "Paused prompt", 100),
            post_tool_use(key, "Read", 200),
            session_end(key, 300),
        ];
        for event in paused_events {
            agent.submit_event(event).await.expect("submit while paused");
        }

        {
            let acc = agent.accumulator.lock().await;
            let sessions = acc.store().list_sessions(10, 0).await.expect("sessions");
            assert_eq!(sessions.len(), 0, "no sessions should be stored while paused");
        }

        // Resume and submit again.
        agent.resume().await.expect("resume");
        assert!(!agent.is_paused().await.expect("is_paused"), "should not be paused");

        let key2 = "pause-test-resumed";
        let resumed_events = [
            session_start(key2),
            user_prompt(key2, "Resumed prompt", 100),
            post_tool_use(key2, "Write", 200),
            session_end(key2, 300),
        ];
        for event in resumed_events {
            agent.submit_event(event).await.expect("submit after resume");
        }

        let acc = agent.accumulator.lock().await;
        let sessions = acc.store().list_sessions(10, 0).await.expect("sessions after resume");
        assert_eq!(sessions.len(), 1, "exactly 1 session stored after resume");
    }

    /// Classification produces a valid output for a debugging-like turn.
    ///
    /// A turn with many Bash invocations, test commands, and errors should
    /// classify as "debugging" (or at least produce a valid classified result).
    #[tokio::test]
    async fn test_classification_debugging_turn_produces_valid_category() {
        let agent = make_agent().await;
        let key = "debugging-turn";

        let events = [
            session_start(key),
            user_prompt(key, "Debug this test failure", 100),
            bash_event(key, "cargo test -- --nocapture", 200),
            bash_event(key, "cargo test 2>&1 | head -50", 300),
            bash_event(key, "cargo test specific_test", 400),
            post_tool_use(key, "Read", 500),
            post_tool_use(key, "Read", 600),
            post_tool_use(key, "Read", 700),
            session_end(key, 800),
        ];

        for event in events {
            agent.submit_event(event).await.expect("submit_event");
        }

        let acc = agent.accumulator.lock().await;
        let sessions = acc.store().list_sessions(10, 0).await.expect("sessions");
        let turns = acc
            .store()
            .get_turns_for_session(&sessions[0].id)
            .await
            .expect("turns");
        assert_eq!(turns.len(), 1, "exactly 1 turn");

        let classification = acc
            .store()
            .get_classification_for_turn(&turns[0].id)
            .await
            .expect("get classification")
            .expect("classification should exist");

        // A bash-heavy turn with test commands should classify as debugging.
        // We accept "debugging" or "unclassified" (if confidence threshold
        // is not met) but not an entirely wrong category.
        let acceptable = ["debugging", "testing", "unclassified", "exploration"];
        assert!(
            acceptable.contains(&classification.category_id.as_str()),
            "bash-heavy test turn should classify as debugging/testing/exploration/unclassified, got: {}",
            classification.category_id
        );
    }

    /// Privacy guard filters out ignored file references before they reach the store.
    #[tokio::test]
    async fn test_privacy_guard_filters_ignored_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let project_dir = tmp.path().to_path_buf();

        // Write a .quarterdeck/ignore file that ignores *.env files.
        let qd_dir = project_dir.join(".quarterdeck");
        std::fs::create_dir_all(&qd_dir).expect("create .quarterdeck");
        std::fs::write(qd_dir.join("ignore"), "*.env\n").expect("write ignore");

        let agent = CoreAgent::with_project_dir(
            project_dir.join("data"),
            Some(project_dir),
        )
        .await
        .expect("agent init");

        let key = "privacy-test";

        let events = [
            session_start(key),
            user_prompt(key, "Reading config", 100),
            post_tool_use_with_file(key, "Read", "/project/.env", FileAction::Read, 200),
            post_tool_use_with_file(key, "Read", "/project/main.rs", FileAction::Read, 300),
            session_end(key, 400),
        ];

        for event in events {
            agent.submit_event(event).await.expect("submit_event");
        }

        let acc = agent.accumulator.lock().await;
        let sessions = acc.store().list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc.store().get_turns_for_session(&sessions[0].id).await.expect("turns");

        let turn_id = &turns[0].id;
        let ref_count: i64 = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM file_references WHERE turn_id = ?",
            turn_id
        )
        .fetch_one(acc.store().pool())
        .await
        .expect("count file refs");

        // Only main.rs should be stored; .env should have been filtered.
        assert_eq!(ref_count, 1, "only non-ignored file reference should be stored");

        let paths: Vec<(Option<String>,)> = sqlx::query_as(
            "SELECT path_cleartext FROM file_references WHERE turn_id = ?",
        )
        .bind(turn_id)
        .fetch_all(acc.store().pool())
        .await
        .expect("fetch paths");

        assert_eq!(paths.len(), 1);
        assert_eq!(
            paths[0].0.as_deref(),
            Some("/project/main.rs"),
            ".env should be filtered, main.rs should remain"
        );
    }

    /// is_paused returns false initially (migration seeds paused=false).
    #[tokio::test]
    async fn test_is_paused_returns_false_initially() {
        let agent = make_agent().await;
        let paused = agent.is_paused().await.expect("is_paused");
        assert!(!paused, "agent should not be paused on init");
    }

    /// data_dir accessor returns the path the agent was initialised with.
    #[tokio::test]
    async fn test_data_dir_accessor_returns_init_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().to_path_buf();
        let agent = CoreAgent::new(data_dir.clone()).await.expect("init");
        assert_eq!(agent.data_dir(), data_dir.as_path());
    }

    /// PreCompact event is processed without error.
    #[tokio::test]
    async fn test_pre_compact_event_accepted_without_error() {
        let agent = make_agent().await;
        let key = "compact-test";

        let events = [
            session_start(key),
            user_prompt(key, "First turn", 100),
            post_tool_use(key, "Read", 200),
            CoreEvent {
                idempotency_key: format!("claude-code-{key}-PreCompact-300"),
                source: "claude-code".to_string(),
                session_key: key.to_string(),
                event_type: CoreEventType::PreCompact,
                occurred_at: Utc::now() + chrono::Duration::milliseconds(300),
                payload: CoreEventPayload::PreCompact(PreCompactPayload {
                    context_tokens: Some(8000),
                }),
                branch: Some("main".to_string()),
                cwd: "/tmp/test".to_string(),
            },
            session_end(key, 400),
        ];

        for event in events {
            agent.submit_event(event).await.expect("submit_event");
        }

        let acc = agent.accumulator.lock().await;
        let sessions = acc.store().list_sessions(10, 0).await.expect("sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].compact_count, 1, "compact_count should be 1 after PreCompact");
    }
}
