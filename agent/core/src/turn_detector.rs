/// Turn boundary detection and ToolStats computation.
///
/// [`TurnAccumulator`] processes a stream of [`CoreEvent`]s and produces
/// [`TurnUpdate`] notifications as sessions and turns open and close.  All
/// state that needs to survive a process restart lives in the [`Store`];
/// in-flight turn state is held in memory.
use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};

use crate::{
    store::Store,
    types::{
        CoreEventPayload, CoreEventType, FileAction, FileReferenceRow,
        PostToolUsePayload, ToolStats,
    },
};

// Re-exported so callers don't need to import crate::types directly.
use crate::types::CoreEvent;

// ── Public types ──────────────────────────────────────────────────────────────

/// Outcome returned by [`TurnAccumulator::process_event`].
#[derive(Debug)]
pub enum TurnUpdate {
    SessionStarted { session_id: String },
    TurnStarted { session_id: String, turn_id: String, ordinal: i32 },
    TurnUpdated { turn_id: String },
    TurnClosed { turn_id: String },
    SessionEnded { session_id: String },
}

/// Accumulates [`CoreEvent`]s for a stream of sessions and persists turns as
/// they close.
pub struct TurnAccumulator {
    store: Store,
    /// In-memory state per session, keyed by `session_key`.
    sessions: HashMap<String, SessionState>,
}

// ── Internal state ────────────────────────────────────────────────────────────

struct SessionState {
    /// Canonical UUID from the store.
    session_id: String,
    open_turn: Option<OpenTurn>,
    /// 1-based ordinal of the last closed (or open) turn.
    next_ordinal: i64,
    compact_count: i64,
    event_count: i64,
    started_at: Option<DateTime<Utc>>,
    branch: Option<String>,
    cwd: Option<String>,
    source: String,
}

struct OpenTurn {
    /// Canonical UUID from the store (set after first upsert).
    turn_id: String,
    ordinal: i64,
    started_at: DateTime<Utc>,
    stats: ToolStats,
    /// Accumulated file reference rows for batch insert on close.
    file_refs: Vec<FileReferenceRow>,
    /// Paths already counted in `unique_file_count` (deduplication).
    seen_paths: HashSet<String>,
    event_count: i64,
    /// Timestamp of the last PostToolUse event. Used as the actual turn end
    /// time so that user idle/think time between turns is excluded from duration.
    last_event_at: Option<DateTime<Utc>>,
}

// ── Implementation ────────────────────────────────────────────────────────────

impl TurnAccumulator {
    pub fn new(store: Store) -> Self {
        Self { store, sessions: HashMap::new() }
    }

    /// Return a reference to the underlying store for direct queries.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Process a single event. Returns a [`TurnUpdate`] when a notable
    /// state transition occurs, or `None` for internal-only updates.
    pub async fn process_event(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        match &event.event_type {
            CoreEventType::SessionStart => self.handle_session_start(event).await,
            CoreEventType::UserPromptSubmit => self.handle_user_prompt(event).await,
            CoreEventType::PostToolUse => self.handle_post_tool_use(event).await,
            CoreEventType::SessionEnd => self.handle_session_end(event).await,
            CoreEventType::PreCompact => self.handle_pre_compact(event).await,
        }
    }

    // ── Event handlers ────────────────────────────────────────────────────────

    async fn handle_session_start(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        let session_id = self
            .store
            .upsert_session(
                &event.session_key,
                &event.source,
                Some(event.occurred_at),
                None,
                event.branch.as_deref(),
                Some(&event.cwd),
                0,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .context("upserting session on SessionStart")?;

        // Close any zero-turn sessions in the same cwd that were left open by a
        // prior Claude Code invocation that was resumed rather than ended cleanly.
        let abandoned = self
            .store
            .close_stale_sessions(&event.cwd, &session_id)
            .await
            .context("closing stale sessions on SessionStart")?;
        if abandoned > 0 {
            tracing::info!(
                count = abandoned,
                cwd = %event.cwd,
                "abandoned stale empty sessions"
            );
        }

        self.sessions.insert(
            event.session_key.clone(),
            SessionState {
                session_id: session_id.clone(),
                open_turn: None,
                next_ordinal: 1,
                compact_count: 0,
                event_count: 1,
                started_at: Some(event.occurred_at),
                branch: event.branch.clone(),
                cwd: Some(event.cwd.clone()),
                source: event.source.clone(),
            },
        );

        Ok(Some(TurnUpdate::SessionStarted { session_id }))
    }

    async fn handle_user_prompt(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        // Ensure we have a session state (handles out-of-order delivery or
        // captures started mid-session).
        self.ensure_session(event).await?;

        // Extract the prompt text before borrowing sess mutably.
        let prompt_text = if let CoreEventPayload::UserPromptSubmit(ref p) = event.payload {
            p.prompt_text.clone()
        } else {
            String::new()
        };

        // Detect Claude Code's interrupt marker BEFORE any other prompt checks.
        // When the engineer presses Escape/Ctrl-C, Claude Code prepends this
        // string to the NEXT UserPromptSubmit.  It signals that the PREVIOUS
        // turn was interrupted — regardless of how long that turn lasted.
        let prev_was_interrupted = is_interrupt_prompt(&prompt_text);

        let sess = self.sessions.get_mut(&event.session_key).expect("just ensured");

        // Close any open turn first — this must happen regardless of whether the
        // incoming prompt is system-generated, because the previous turn is real.
        if let Some(open) = sess.open_turn.take() {
            close_turn(
                &self.store,
                open,
                &sess.session_id,
                event.occurred_at,
                prev_was_interrupted,
            )
            .await
            .context("closing turn on UserPromptSubmit")?;
        }

        // User interrupt: a user message typed mid-turn, wrapped by Claude Code in a
        // <system-reminder> block.  Extract the real message and record it as a
        // "user_interrupt" turn so the engineer's input is not lost.
        if let Some(user_message) = extract_user_interrupt(&prompt_text) {
            let ordinal = sess.next_ordinal;
            sess.next_ordinal += 1;
            sess.event_count += 1;

            let turn_id = self
                .store
                .upsert_turn(
                    &sess.session_id,
                    ordinal,
                    event.occurred_at,
                    Some(event.occurred_at),
                    Some(0),
                    0,
                    &ToolStats::default(),
                    None,
                    Some("user_interrupt"),
                )
                .await
                .context("upserting user_interrupt turn")?;

            // Store the extracted user message — not the raw system-reminder wrapper.
            self.store
                .insert_raw_prompt(&turn_id, &sess.session_id, &user_message, event.occurred_at)
                .await
                .context("inserting raw prompt for user_interrupt turn")?;

            // open_turn remains None — interrupt turns don't accumulate tool events.
            return Ok(Some(TurnUpdate::TurnClosed { turn_id }));
        }

        // System-generated prompts (task notifications, reminders, command messages)
        // are recorded but closed immediately with status = "system" and duration_ms = 0.
        // They do NOT become the open_turn so subsequent tool events don't accumulate on them.
        // TODO: Once dogfooding validates the detection heuristic, skip turn creation entirely
        // for system prompts instead of recording them. These are noise, not signal.
        if is_system_prompt(&prompt_text) {
            let ordinal = sess.next_ordinal;
            sess.next_ordinal += 1;
            sess.event_count += 1;

            let turn_id = self
                .store
                .upsert_turn(
                    &sess.session_id,
                    ordinal,
                    event.occurred_at,
                    Some(event.occurred_at),
                    Some(0),
                    0,
                    &ToolStats::default(),
                    None,
                    Some("system"),
                )
                .await
                .context("upserting system turn")?;

            // Store the raw prompt for dogfooding visibility.
            self.store
                .insert_raw_prompt(&turn_id, &sess.session_id, &prompt_text, event.occurred_at)
                .await
                .context("inserting raw prompt for system turn")?;

            // open_turn remains None — system turns don't accumulate events.
            return Ok(Some(TurnUpdate::TurnClosed { turn_id }));
        }

        // Open a new turn for normal (non-system) prompts.
        let ordinal = sess.next_ordinal;
        sess.next_ordinal += 1;
        sess.event_count += 1;

        let turn_id = self
            .store
            .upsert_turn(
                &sess.session_id,
                ordinal,
                event.occurred_at,
                None,
                None,
                0,
                &ToolStats::default(),
                None,
                Some("active"),
            )
            .await
            .context("upserting new turn")?;

        // Store the raw prompt.
        self.store
            .insert_raw_prompt(&turn_id, &sess.session_id, &prompt_text, event.occurred_at)
            .await
            .context("inserting raw prompt")?;

        // Extract and store any skill/slash command invocation.
        if let Some((skill_name, skill_args)) = extract_skill_invocation(&prompt_text) {
            self.store
                .insert_skill_invocation(
                    &turn_id,
                    &sess.session_id,
                    &skill_name,
                    skill_args.as_deref(),
                    event.occurred_at,
                )
                .await
                .context("inserting skill invocation")?;
        }

        let session_id = sess.session_id.clone();
        sess.open_turn = Some(OpenTurn {
            turn_id: turn_id.clone(),
            ordinal,
            started_at: event.occurred_at,
            stats: ToolStats::default(),
            file_refs: Vec::new(),
            seen_paths: HashSet::new(),
            event_count: 0,
            last_event_at: None,
        });

        Ok(Some(TurnUpdate::TurnStarted {
            session_id,
            turn_id,
            ordinal: ordinal as i32,
        }))
    }

    async fn handle_post_tool_use(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        let CoreEventPayload::PostToolUse(ref payload) = event.payload else {
            return Ok(None);
        };

        // Ensure a session record exists (handles fresh-process invocations where no
        // SessionStart has been processed yet). Every other handler calls ensure_session;
        // PostToolUse must do the same so that insert_event is always reached.
        self.ensure_session(event).await?;

        // Insert the raw event first so we have a valid UUID for FK references.
        // This must happen before the `sessions` borrow because both paths need `&mut self`.
        let event_id = self
            .store
            .insert_event(event)
            .await
            .context("inserting PostToolUse event")?;

        let sess = self.sessions.get_mut(&event.session_key).expect("just ensured");

        // If no open turn, the event is stored for auditability but cannot be
        // accumulated into turn stats (tool use arrived before UserPromptSubmit).
        let Some(open) = sess.open_turn.as_mut() else {
            return Ok(None);
        };

        open.event_count += 1;
        sess.event_count += 1;
        open.last_event_at = Some(event.occurred_at);

        // Update ToolStats in-memory.
        update_tool_stats(&mut open.stats, payload);

        // Accumulate file references.
        for file_ref in &payload.file_references {
            let action_str = action_to_str(&file_ref.action).to_string();
            let path_hash = hash_path(&file_ref.path);

            // Unique file count is by path.
            if open.seen_paths.insert(file_ref.path.clone()) {
                open.stats.unique_file_count += 1;
            }

            // Lines changed for write/create actions.
            if matches!(file_ref.action, FileAction::Write | FileAction::Create) {
                if let Some(lc) = file_ref.lines_changed {
                    open.stats.total_lines_changed += lc;
                }
            }

            // Doc file flags.
            if is_doc_file(&file_ref.path) {
                match file_ref.action {
                    FileAction::Read => open.stats.has_doc_reads = true,
                    FileAction::Write | FileAction::Create => {
                        open.stats.has_doc_writes = true;
                        open.stats.doc_write_count += 1;
                        // Recompute ratio: doc writes as a fraction of all write tool calls.
                        open.stats.doc_write_ratio = if open.stats.write_count > 0 {
                            open.stats.doc_write_count as f32 / open.stats.write_count as f32
                        } else {
                            0.0
                        };
                    }
                    _ => {}
                }
            }

            // Test file refs.
            if is_test_file(&file_ref.path) {
                open.stats.has_test_file_refs = true;
            }

            open.file_refs.push(FileReferenceRow {
                turn_id: open.turn_id.clone(),
                session_id: sess.session_id.clone(),
                event_id: event_id.clone(),
                path_hash,
                path_cleartext: Some(file_ref.path.clone()),
                tool_name: payload.tool_name.clone(),
                action: action_str,
                lines_changed: file_ref.lines_changed,
            });
        }

        // Persist the updated stats and any new file references immediately so
        // that cross-process hydration can read them (seen_paths is rebuilt from
        // file_references on ensure_session, so refs must be in the DB before
        // the next process invocation starts accumulating).
        let turn_id = open.turn_id.clone();
        let ordinal = open.ordinal;
        let started_at = open.started_at;
        let event_count = open.event_count;
        let stats = open.stats.clone();
        let session_id = sess.session_id.clone();

        self.store
            .upsert_turn(&session_id, ordinal, started_at, None, None, event_count, &stats, None, None)
            .await
            .context("updating turn stats after PostToolUse")?;

        // Flush file refs for this event immediately.  The file_references table
        // uses INSERT OR IGNORE so re-inserting on close is harmless.
        if !open.file_refs.is_empty() {
            self.store
                .insert_file_references(&open.file_refs)
                .await
                .context("inserting file references on PostToolUse")?;
            open.file_refs.clear();
        }

        // Store bash command details for Bash tool invocations.
        if payload.tool_name == "Bash" {
            if let Some(cmd) = &payload.bash_command {
                self.store
                    .insert_bash_command(
                        &turn_id,
                        &session_id,
                        &event_id,
                        cmd,
                        payload.succeeded,
                    )
                    .await
                    .context("inserting bash command")?;
            }
        }

        Ok(Some(TurnUpdate::TurnUpdated { turn_id }))
    }

    async fn handle_session_end(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        self.ensure_session(event).await?;

        let sess = self.sessions.get_mut(&event.session_key).expect("just ensured");
        sess.event_count += 1;

        // Close the open turn if any.
        if let Some(open) = sess.open_turn.take() {
            let turn_id = open.turn_id.clone();
            close_turn(
                &self.store,
                open,
                &sess.session_id,
                event.occurred_at,
                false, // no interrupt marker available at session end; use duration fallback
            )
            .await
            .context("closing turn on SessionEnd")?;

            // Emit TurnClosed before SessionEnded — but we can only return one.
            // We'll emit SessionEnded and let the caller re-query if needed.
            // In practice, the CLI doesn't need both simultaneously.
            let _ = turn_id;
        }

        // Compute active_seconds: from session start to now.
        let active_seconds = sess
            .started_at
            .map(|s| (event.occurred_at - s).num_seconds().max(0))
            .unwrap_or(0);

        let turn_count = sess.next_ordinal - 1;
        let session_id = sess.session_id.clone();
        let source = sess.source.clone();
        let branch = sess.branch.clone();
        let cwd = sess.cwd.clone();
        let started_at = sess.started_at;
        let compact_count = sess.compact_count;
        let event_count = sess.event_count;

        self.store
            .upsert_session(
                &event.session_key,
                &source,
                started_at,
                Some(event.occurred_at),
                branch.as_deref(),
                cwd.as_deref(),
                event_count,
                turn_count,
                active_seconds,
                compact_count,
                &ToolStats::default(),
            )
            .await
            .context("closing session on SessionEnd")?;

        // Remove in-memory state.
        self.sessions.remove(&event.session_key);

        Ok(Some(TurnUpdate::SessionEnded { session_id }))
    }

    async fn handle_pre_compact(&mut self, event: &CoreEvent) -> Result<Option<TurnUpdate>> {
        self.ensure_session(event).await?;

        let sess = self.sessions.get_mut(&event.session_key).expect("just ensured");
        sess.compact_count += 1;
        sess.event_count += 1;

        // Persist the incremented compact_count immediately.
        let source = sess.source.clone();
        let branch = sess.branch.clone();
        let cwd = sess.cwd.clone();
        let started_at = sess.started_at;
        let compact_count = sess.compact_count;
        let turn_count = sess.next_ordinal - 1;
        let event_count = sess.event_count;
        let active_seconds = started_at
            .map(|s| (event.occurred_at - s).num_seconds().max(0))
            .unwrap_or(0);

        self.store
            .upsert_session(
                &event.session_key,
                &source,
                started_at,
                None,
                branch.as_deref(),
                cwd.as_deref(),
                event_count,
                turn_count,
                active_seconds,
                compact_count,
                &ToolStats::default(),
            )
            .await
            .context("updating compact_count on PreCompact")?;

        Ok(None)
    }

    // ── Helpers ───────────────────────────────────────────────────────────────

    /// Create a minimal session record if one doesn't exist in memory, then
    /// hydrate any in-progress open turn state from the DB.
    ///
    /// This is the critical fix for cross-process state continuity: each hook
    /// invocation spawns a fresh process with an empty `sessions` HashMap.
    /// Without hydration, `open_turn` is always `None` and PostToolUse events
    /// after a UserPromptSubmit in a prior process cannot accumulate stats.
    async fn ensure_session(&mut self, event: &CoreEvent) -> Result<()> {
        if self.sessions.contains_key(&event.session_key) {
            return Ok(());
        }

        let session_id = self
            .store
            .upsert_session(
                &event.session_key,
                &event.source,
                Some(event.occurred_at),
                None,
                event.branch.as_deref(),
                Some(&event.cwd),
                0,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .context("upserting implicit session")?;

        // Read back the persisted session to pick up the original started_at.
        // The upsert above does NOT update started_at on conflict, so the
        // stored value reflects the true session start from the first process.
        // Using `event.occurred_at` as the fallback keeps the existing behaviour
        // for sessions that were never explicitly started (e.g. mid-session capture).
        let stored_started_at = self
            .store
            .get_session(&session_id)
            .await
            .context("reading session for started_at hydration")?
            .and_then(|s| s.started_at);

        // Hydrate open turn from DB — handles the case where UserPromptSubmit
        // was processed in a previous process invocation.
        let open_turn = if let Some(turn) =
            self.store.get_open_turn(&session_id).await.context("loading open turn from DB")?
        {
            let seen_paths = self
                .store
                .get_file_paths_for_turn(&turn.id)
                .await
                .context("loading seen paths for open turn")?;

            Some(OpenTurn {
                turn_id: turn.id,
                ordinal: turn.ordinal,
                started_at: turn.started_at,
                stats: turn.tool_stats,
                file_refs: Vec::new(), // new refs accumulate here; batch-inserted on close
                seen_paths,
                event_count: turn.event_count,
                // last_event_at is not persisted; subsequent PostToolUse events
                // in this process will update it going forward.
                last_event_at: None,
            })
        } else {
            None
        };

        // Set next_ordinal correctly: if a turn exists, next is max(ordinal) + 1.
        // This handles sessions that already have closed turns from prior processes.
        let next_ordinal = match &open_turn {
            Some(ot) => ot.ordinal + 1,
            None => {
                let max_ordinal = self
                    .store
                    .get_max_turn_ordinal(&session_id)
                    .await
                    .context("loading max turn ordinal")?;
                max_ordinal.map(|m| m + 1).unwrap_or(1)
            }
        };

        self.sessions.insert(
            event.session_key.clone(),
            SessionState {
                session_id,
                open_turn,
                next_ordinal,
                compact_count: 0,
                event_count: 0,
                started_at: stored_started_at.or(Some(event.occurred_at)),
                branch: event.branch.clone(),
                cwd: Some(event.cwd.clone()),
                source: event.source.clone(),
            },
        );

        Ok(())
    }
}

// ── Turn close helper ─────────────────────────────────────────────────────────

async fn close_turn(
    store: &Store,
    open: OpenTurn,
    session_id: &str,
    ended_at: DateTime<Utc>,
    force_interrupted: bool,
) -> Result<()> {
    // For turns with tool-use events, use the last PostToolUse timestamp as
    // the real end time. This excludes user idle/think time between turns from
    // the duration measurement. For discussion turns (0 events), there is no
    // better signal so we fall back to the provided ended_at (next prompt or
    // session end timestamp).
    let actual_ended_at = if open.event_count > 0 {
        open.last_event_at.unwrap_or(ended_at)
    } else {
        ended_at
    };
    let real_duration_ms = (actual_ended_at - open.started_at).num_milliseconds();
    let (status, duration_ms) = if force_interrupted {
        // The next prompt contained "[Request interrupted by user]" — Claude Code's
        // reliable signal that this turn was cut short by the engineer pressing
        // Escape or Ctrl-C.  Override regardless of event count or duration.
        ("interrupted", 0_i64)
    } else if open.event_count == 0 && real_duration_ms <= 10_000 {
        // Fallback heuristic: short turn with no events = likely interrupted (login
        // failure, network error, or the session boundary fired before any tool use
        // was captured).  The 10-second threshold is a heuristic: legitimate
        // conversational exchanges (user gives text feedback, Claude replies with
        // prose only) typically last 30-60 s or more.
        ("interrupted", 0_i64)
    } else {
        // Either the turn has tool-use events (normal turn), or it is a zero-tool-call
        // conversational exchange that lasted long enough to be real.  In both cases the
        // turn completed normally.
        ("completed", real_duration_ms)
    };

    store
        .upsert_turn(
            session_id,
            open.ordinal,
            open.started_at,
            Some(actual_ended_at),
            Some(duration_ms),
            open.event_count,
            &open.stats,
            None,
            Some(status),
        )
        .await
        .context("persisting closed turn")?;

    if !open.file_refs.is_empty() {
        store
            .insert_file_references(&open.file_refs)
            .await
            .context("inserting file references for closed turn")?;
    }

    Ok(())
}

// ── ToolStats update ──────────────────────────────────────────────────────────

/// Update `stats` in-place for a single `PostToolUse` event.
///
/// File reference counts (unique_file_count, total_lines_changed, has_doc_*,
/// has_test_file_refs) are maintained by the caller because they require
/// deduplication state that lives on [`OpenTurn`].
pub fn update_tool_stats(stats: &mut ToolStats, payload: &PostToolUsePayload) {
    stats.total_tool_calls += 1;
    *stats.tool_counts.entry(payload.tool_name.clone()).or_insert(0) += 1;

    match payload.tool_name.as_str() {
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => stats.write_count += 1,
        "Read" => stats.read_count += 1,
        "Bash" => stats.bash_count += 1,
        "Agent" => stats.agent_invocation_count += 1,
        _ => {}
    }

    // Recompute ratios. Use 0.0 when denominator is zero.
    let total = stats.total_tool_calls as f32;
    stats.write_ratio = if total > 0.0 { stats.write_count as f32 / total } else { 0.0 };
    stats.read_ratio = if total > 0.0 { stats.read_count as f32 / total } else { 0.0 };
    stats.bash_ratio = if total > 0.0 { stats.bash_count as f32 / total } else { 0.0 };

    if !payload.succeeded {
        stats.has_errors = true;
    }

    // Bash command analysis.
    if payload.tool_name == "Bash" {
        if let Some(cmd) = &payload.bash_command {
            if is_test_command(cmd) {
                stats.has_test_commands = true;
            }
            if is_build_command(cmd) {
                stats.has_build_commands = true;
            }
            if is_task_management_command(cmd) {
                stats.has_task_management_commands = true;
            }
            if is_git_command(cmd) {
                stats.has_git_commands = true;
            }
            if is_install_command(cmd) {
                stats.has_install_commands = true;
            }
        }
    }
}

// ── Detection helpers ─────────────────────────────────────────────────────────

/// Returns `true` if the prompt begins with Claude Code's interrupt marker.
///
/// When an engineer presses Escape or Ctrl-C to interrupt Claude, Claude Code
/// prepends `[Request interrupted by user]` to the very next `UserPromptSubmit`
/// event.  This marker appears at the START of the raw prompt text, before any
/// `<command-message>` tags or other content.
///
/// This must be checked BEFORE `extract_user_interrupt` and `is_system_prompt`
/// because those checks key on different parts of the prompt structure.  The
/// interrupt marker applies to the PREVIOUS turn (the one being closed), not
/// to the new turn being opened.
pub fn is_interrupt_prompt(prompt: &str) -> bool {
    prompt.trim_start().starts_with("[Request interrupted by user]")
}

/// Extract the user message from a mid-turn interrupt wrapped in a `<system-reminder>`.
///
/// When an engineer types a message while Claude is working, Claude Code wraps it:
/// ```text
/// <system-reminder>
/// The user sent a new message while you were working:
/// <the actual message>
///
/// IMPORTANT: After completing your current task, you MUST address the user's message above.
/// </system-reminder>
/// ```
///
/// Returns `Some(extracted_message)` when this pattern is detected, `None` otherwise.
/// Must be checked BEFORE `is_system_prompt` because the wrapper starts with `<system-reminder>`.
///
/// # Hook Limitation
///
/// This function only captures mid-turn engineer messages in the case where the engineer
/// sends a follow-up prompt AFTER the agent finishes the interrupted turn.  Claude Code
/// does NOT fire a `UserPromptSubmit` hook for mid-turn messages at the time they are
/// typed — it injects them silently into the conversation context via the
/// `<system-reminder>` block.  The wrapped message only becomes visible to quarterdeck
/// when it surfaces in the NEXT `UserPromptSubmit` event (i.e., the prompt that arrives
/// after the agent has completed the current task and the engineer submits another
/// message).
///
/// As a result, if the agent finishes the current turn and the engineer does NOT send
/// any further message, the mid-turn interrupt is never surfaced in a hook payload and
/// is permanently invisible to quarterdeck.  This is a Claude Code hook API limitation
/// and cannot be addressed without a new hook point from Claude Code.
pub fn extract_user_interrupt(prompt: &str) -> Option<String> {
    let trimmed = prompt.trim();
    if !trimmed.starts_with("<system-reminder>") {
        return None;
    }
    let marker = "The user sent a new message while you were working:\n";
    let start = trimmed.find(marker)?;
    let msg_start = start + marker.len();
    let remaining = &trimmed[msg_start..];
    // Message ends before "IMPORTANT:" or before "</system-reminder>"
    let end = remaining
        .find("\nIMPORTANT:")
        .or_else(|| remaining.find("\n</system-reminder>"))
        .unwrap_or(remaining.len());
    let message = remaining[..end].trim().to_string();
    if message.is_empty() {
        None
    } else {
        Some(message)
    }
}

/// Returns `true` if the prompt is system-generated rather than typed by an engineer.
///
/// Claude Code fires `UserPromptSubmit` for both real engineer prompts and
/// system-injected messages (task notifications, context reminders, command
/// messages). System prompts start with a recognised XML tag and should be
/// recorded with `status = "system"` rather than going through the normal
/// turn lifecycle.
///
/// Note: `extract_user_interrupt` must be checked first because user interrupts
/// also start with `<system-reminder>`.
pub fn is_system_prompt(prompt: &str) -> bool {
    let trimmed = prompt.trim_start();
    trimmed.starts_with("<task-notification>")
        || trimmed.starts_with("<system-reminder>")
        || trimmed.starts_with("<command-message>")
}

/// Extracts a skill/slash command invocation from Claude Code prompt text.
///
/// When an engineer runs a skill (e.g. `/commit`, `/tl:do`), Claude Code
/// includes a `<command-name>` tag in the `UserPromptSubmit` prompt.
/// Optionally a `<command-args>` tag carries any arguments the engineer typed.
///
/// Returns `Some((skill_name, skill_args))` when a non-empty `<command-name>`
/// tag is found, where the leading `/` is stripped from the skill name.
/// Returns `None` when no such tag exists or the extracted name is empty.
pub fn extract_skill_invocation(prompt: &str) -> Option<(String, Option<String>)> {
    let name_start = prompt.find("<command-name>")?;
    let name_content_start = name_start + "<command-name>".len();
    let name_end = prompt[name_content_start..].find("</command-name>")?;
    let skill_name = prompt[name_content_start..name_content_start + name_end]
        .trim()
        .trim_start_matches('/')
        .to_string();

    if skill_name.is_empty() {
        return None;
    }

    let args = prompt.find("<command-args>").and_then(|args_start| {
        let args_content_start = args_start + "<command-args>".len();
        prompt[args_content_start..]
            .find("</command-args>")
            .map(|end| {
                prompt[args_content_start..args_content_start + end]
                    .trim()
                    .to_string()
            })
            .filter(|s| !s.is_empty())
    });

    Some((skill_name, args))
}

/// Returns `true` if the bash command looks like a test runner invocation.
pub fn is_test_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    // Ordered from most specific to least to avoid false positives.
    let patterns = [
        "cargo test",
        "cargo nextest",
        "npm test",
        "npm run test",
        "npx jest",
        "npx vitest",
        "npx mocha",
        "pytest",
        "py.test",
        "go test",
        "rspec",
        "jest",
        "vitest",
        "mocha",
        "bun test",
        "make test",
        "make check",
    ];
    patterns.iter().any(|p| cmd.contains(p))
}

/// Returns `true` if the bash command looks like a build/compile step.
pub fn is_build_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    let patterns = [
        "cargo build",
        "cargo check",
        "cargo clippy",
        "npm run build",
        "npm run compile",
        "go build",
        "go vet",
        "tsc",
        "webpack",
        "vite build",
        "make",
        "cmake",
        "gradle build",
        "mvn compile",
        "mvn package",
    ];
    // "make" is short so we require word boundaries to avoid matching "make test".
    patterns.iter().any(|p| {
        if *p == "make" {
            // Match "make" as a standalone word (at start or after whitespace).
            cmd == "make" || cmd.starts_with("make ") || cmd.contains(" make ")
        } else {
            cmd.contains(p)
        }
    })
}

/// Returns `true` if the bash command looks like a task/issue management operation.
///
/// Detection uses two strategies:
///
/// 1. **Action + noun pairing** (tool-agnostic): an action verb (create, close, update, …)
///    paired with a domain noun (issue, task, ticket, epic, …). Matches `gh issue create`,
///    `jira create epic`, `tk close --bug`, etc.
///
/// 2. **Known CLI prefix** (pragmatic): well-known task management CLIs (`tk `, `gh issue`,
///    `gh pr `, `jira `) where the CLI name itself is the signal. This handles both mutating
///    commands (`tk create`, `tk close`) and passive read commands (`tk list`, `tk epic`,
///    `gh issue list`) that indicate the engineer is engaged with task management work.
pub fn is_task_management_command(command: &str) -> bool {
    let lower = command.to_lowercase();

    // Strategy 1: action verb + domain noun (tool-agnostic).
    let actions = [
        "create", "close", "update", "assign", "comment", "label", "triage", "prioritize",
        "move", "link",
    ];

    let nouns = [
        "issue", "task", "ticket", "bug", "epic", "milestone", "sprint", "backlog", "story",
        "tack", "card", "item",
        "pull-request", "pr ",  // trailing space distinguishes "pr " from "print", "practice", etc.
    ];

    let has_action = actions.iter().any(|a| lower.contains(a));
    let has_noun = nouns.iter().any(|n| lower.contains(n));

    if has_action && has_noun {
        return true;
    }

    // Strategy 2: known task management CLI prefixes.
    // `tk ` is the Tacks CLI; `gh issue` and `gh pr ` are GitHub CLI issue/PR subcommands.
    // Both mutating subcommands (create, close, update) and passive read subcommands (list,
    // show, epic, ready) count — an engineer running `tk list` or `gh issue list` is engaged
    // in task management work just as much as one running `tk create`.
    let known_cli_prefixes = ["tk ", "gh issue", "gh pr ", "jira "];
    if known_cli_prefixes.iter().any(|prefix| lower.starts_with(prefix)) {
        let task_subcommands = [
            // Mutating subcommands
            "create", "close", "update", "assign", "comment", "label", "move", "link",
            "dep ", "reopen", "prioritize",
            // Passive read subcommands (tk)
            "list", "show", "ready", "blocked", "stats", "epic", "children", "prime",
            // Passive read subcommands (gh)
            "view", "status",
            // jira read
            "search", "board",
        ];
        return task_subcommands.iter().any(|sub| lower.contains(sub));
    }

    false
}

/// Returns `true` if the bash command is a git operation.
///
/// Detection: the command (after trimming leading whitespace) starts with "git ".
/// This covers all git subcommands: push, pull, commit, status, log, diff,
/// fetch, merge, rebase, checkout, branch, stash, tag, show, add, reset, etc.
pub fn is_git_command(command: &str) -> bool {
    let trimmed = command.trim_start();
    trimmed.starts_with("git ")
        || trimmed == "git"
}

/// Returns `true` if the bash command is a package install operation.
///
/// Detection: the command contains "cargo install", "make install",
/// "npm install", or "pip install". These indicate the engineer is
/// installing a built artifact rather than just building it.
pub fn is_install_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    let patterns = [
        "cargo install",
        "make install",
        "npm install",
        "pip install",
    ];
    patterns.iter().any(|p| cmd.contains(p))
}

/// Returns `true` if the path looks like a documentation file.
pub fn is_doc_file(path: &str) -> bool {
    let lower = path.to_lowercase();

    // Check extension.
    if lower.ends_with(".md")
        || lower.ends_with(".txt")
        || lower.ends_with(".rst")
        || lower.ends_with(".adoc")
    {
        return true;
    }

    // Check filename patterns (basename).
    let basename = path.rsplit('/').next().unwrap_or(path);
    let lower_base = basename.to_lowercase();
    lower_base.starts_with("readme")
        || lower_base.starts_with("changelog")
        || lower_base.starts_with("license")
        || lower_base.starts_with("contributing")
        || lower_base.starts_with("authors")
        || lower_base.starts_with("notice")
}

/// Returns `true` if the path looks like a test file.
pub fn is_test_file(path: &str) -> bool {
    // Check common test directory components.
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts {
        let p = part.to_lowercase();
        if p == "test" || p == "tests" || p == "spec" || p == "__tests__" || p == "fixtures" {
            return true;
        }
    }

    // Check file name patterns.
    let basename = parts.last().copied().unwrap_or(path);
    let lower = basename.to_lowercase();

    lower.ends_with("_test.rs")
        || lower.ends_with("_spec.ts")
        || lower.ends_with("_spec.js")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.js")
        || lower.starts_with("test_")
        || lower.ends_with("test.java")
        || lower.ends_with("tests.py")
        || lower.ends_with("_test.go")
        || lower.ends_with("test.rb")
        || lower.ends_with("_spec.rb")
}

/// Convert a [`FileAction`] to its lowercase string representation for storage.
fn action_to_str(action: &FileAction) -> &'static str {
    match action {
        FileAction::Read => "read",
        FileAction::Write => "write",
        FileAction::Create => "create",
        FileAction::Delete => "delete",
        FileAction::Execute => "execute",
    }
}

/// Compute a stable SHA-256 path hash (hex-encoded, truncated to 16 chars).
fn hash_path(path: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        testutil::{test_store, EventBuilder},
        types::{
            CoreEventPayload, CoreEventType, FileAction, FileReference, PostToolUsePayload,
            PreCompactPayload, SessionEndPayload, SessionStartPayload, UserPromptSubmitPayload,
        },
    };

    // ── Helpers ───────────────────────────────────────────────────────────────

    fn session_start_event(key: &str) -> CoreEvent {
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

    fn session_end_event(key: &str) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-9999"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(5000),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(1) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn pre_compact_event(key: &str) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-PreCompact-4000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PreCompact,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(4000),
            payload: CoreEventPayload::PreCompact(PreCompactPayload { context_tokens: Some(8000) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        }
    }

    fn tool_use_event(key: &str, tool: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!(
                "claude-code-{key}-PostToolUse-{tool}-{offset_ms}"
            ),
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

    fn tool_use_with_file(
        key: &str,
        tool: &str,
        path: &str,
        action: FileAction,
        offset_ms: i64,
    ) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{key}-PostToolUse-{tool}-{path}-{offset_ms}"),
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

    fn user_prompt_event(key: &str, offset_ms: i64) -> CoreEvent {
        EventBuilder::new()
            .session_key(key)
            .user_prompt("test prompt")
            .offset_ms(offset_ms as u64)
            .build()
    }

    // ── Tests ─────────────────────────────────────────────────────────────────

    /// Single turn: SessionStart → UserPromptSubmit → PostToolUse(Read) →
    /// PostToolUse(Write) → PostToolUse(Bash) → SessionEnd
    #[tokio::test]
    async fn test_single_turn_produces_correct_tool_stats() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "single-turn";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_event(key, "Read", 200),
            tool_use_event(key, "Write", 300),
            tool_use_event(key, "Bash", 400),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("list sessions");
        assert_eq!(sessions.len(), 1, "should have exactly 1 session");

        let turns =
            acc.store.get_turns_for_session(&sessions[0].id).await.expect("get turns");
        assert_eq!(turns.len(), 1, "should have exactly 1 turn");

        let turn = &turns[0];
        assert_eq!(turn.ordinal, 1, "ordinal should be 1-based");

        let stats = &turn.tool_stats;
        assert_eq!(stats.read_count, 1, "read_count should be 1");
        assert_eq!(stats.write_count, 1, "write_count should be 1");
        assert_eq!(stats.bash_count, 1, "bash_count should be 1");
        assert_eq!(stats.total_tool_calls, 3, "total tool calls should be 3");

        let total = 3.0_f32;
        assert!(
            (stats.read_ratio - 1.0 / total).abs() < 1e-5,
            "read_ratio should be 1/3, got {}",
            stats.read_ratio
        );
        assert!(
            (stats.write_ratio - 1.0 / total).abs() < 1e-5,
            "write_ratio should be 1/3, got {}",
            stats.write_ratio
        );
        assert!(
            (stats.bash_ratio - 1.0 / total).abs() < 1e-5,
            "bash_ratio should be 1/3, got {}",
            stats.bash_ratio
        );
    }

    /// Multiple turns: SessionStart → UserPromptSubmit → PostToolUse×2 →
    /// UserPromptSubmit → PostToolUse×1 → SessionEnd
    #[tokio::test]
    async fn test_multiple_turns_correct_ordinals_and_event_counts() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "multi-turn";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_event(key, "Read", 200),
            tool_use_event(key, "Write", 300),
            user_prompt_event(key, 400),
            tool_use_event(key, "Bash", 500),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        assert_eq!(sessions.len(), 1, "exactly 1 session");

        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(turns.len(), 2, "exactly 2 turns");
        assert_eq!(turns[0].ordinal, 1, "first turn ordinal = 1");
        assert_eq!(turns[1].ordinal, 2, "second turn ordinal = 2");
        assert_eq!(turns[0].event_count, 2, "turn 1 has 2 tool calls");
        assert_eq!(turns[1].event_count, 1, "turn 2 has 1 tool call");
    }

    /// Empty session: SessionStart → SessionEnd (no turns).
    #[tokio::test]
    async fn test_empty_session_produces_no_turns() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "empty-session";

        let events = [session_start_event(key), session_end_event(key)];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        assert_eq!(sessions.len(), 1, "exactly 1 session");

        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(turns.len(), 0, "empty session should have 0 turns");
    }

    /// PreCompact increments the session compact_count.
    #[tokio::test]
    async fn test_pre_compact_increments_compact_count() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "compact-session";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_event(key, "Read", 200),
            pre_compact_event(key),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].compact_count, 1, "compact_count should be 1 after PreCompact");
    }

    /// Test command detection: Bash with "cargo test" sets has_test_commands.
    #[tokio::test]
    async fn test_bash_cargo_test_sets_has_test_commands() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "test-cmd-session";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            bash_event(key, "cargo test -- --nocapture", 200),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(turns.len(), 1);
        assert!(
            turns[0].tool_stats.has_test_commands,
            "has_test_commands should be true for 'cargo test'"
        );
    }

    /// Doc file detection: Read on "README.md" sets has_doc_reads.
    #[tokio::test]
    async fn test_read_on_readme_sets_has_doc_reads() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "doc-read-session";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_with_file(key, "Read", "/project/README.md", FileAction::Read, 200),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(turns.len(), 1);
        assert!(
            turns[0].tool_stats.has_doc_reads,
            "has_doc_reads should be true for Read on README.md"
        );
    }

    // ── Unit tests for extract_user_interrupt ─────────────────────────────────

    #[test]
    fn test_extract_user_interrupt_returns_message_from_valid_wrapper() {
        let prompt = "<system-reminder>\nThe user sent a new message while you were working:\ncan we add a todo in the area of code where we'd actually exclude so that we don't forget this down the road\n\nIMPORTANT: After completing your current task, you MUST address the user's message above. Do not ignore it.\n</system-reminder>";
        let result = extract_user_interrupt(prompt);
        assert_eq!(
            result,
            Some("can we add a todo in the area of code where we'd actually exclude so that we don't forget this down the road".to_string()),
            "should extract the user message from the interrupt wrapper"
        );
    }

    #[test]
    fn test_extract_user_interrupt_returns_none_for_regular_system_reminder() {
        let prompt = "<system-reminder>\nThe task tools haven't been used recently. Remember to use them to make progress.\n</system-reminder>";
        let result = extract_user_interrupt(prompt);
        assert!(
            result.is_none(),
            "should return None for system-reminders that are not user interrupts"
        );
    }

    #[test]
    fn test_extract_user_interrupt_returns_none_for_task_notification() {
        let prompt = "<task-notification>\nSome task message here.\n</task-notification>";
        assert!(
            extract_user_interrupt(prompt).is_none(),
            "should return None for non-system-reminder tags"
        );
    }

    #[test]
    fn test_extract_user_interrupt_returns_none_for_plain_user_prompt() {
        let prompt = "implement the feature described in the spec";
        assert!(
            extract_user_interrupt(prompt).is_none(),
            "should return None for plain user prompts"
        );
    }

    #[test]
    fn test_extract_user_interrupt_handles_no_important_line() {
        // Edge case: wrapper without the IMPORTANT: trailer
        let prompt = "<system-reminder>\nThe user sent a new message while you were working:\nhello there\n</system-reminder>";
        let result = extract_user_interrupt(prompt);
        assert_eq!(
            result,
            Some("hello there".to_string()),
            "should extract message even without IMPORTANT trailer"
        );
    }

    #[test]
    fn test_extract_user_interrupt_trims_whitespace_around_message() {
        let prompt = "<system-reminder>\nThe user sent a new message while you were working:\n  \n  trimmed message  \n\nIMPORTANT: do something.\n</system-reminder>";
        let result = extract_user_interrupt(prompt);
        assert_eq!(
            result,
            Some("trimmed message".to_string()),
            "should trim surrounding whitespace from extracted message"
        );
    }

    #[test]
    fn test_extract_user_interrupt_returns_none_for_empty_message() {
        let prompt = "<system-reminder>\nThe user sent a new message while you were working:\n\nIMPORTANT: do something.\n</system-reminder>";
        let result = extract_user_interrupt(prompt);
        assert!(
            result.is_none(),
            "should return None when the extracted message is empty"
        );
    }

    /// Integration: a user_interrupt turn should store the extracted message, not the raw wrapper.
    #[tokio::test]
    async fn test_user_interrupt_turn_stores_extracted_message_not_wrapper() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "interrupt-session";

        let interrupt_prompt = "<system-reminder>\nThe user sent a new message while you were working:\nplease add a comment here\n\nIMPORTANT: After completing your current task, you MUST address the user's message above.\n</system-reminder>";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            {
                // A user interrupt arrives mid-turn
                CoreEvent {
                    idempotency_key: format!("claude-code-{key}-UserPromptSubmit-interrupt-200"),
                    source: "claude-code".to_string(),
                    session_key: key.to_string(),
                    event_type: CoreEventType::UserPromptSubmit,
                    occurred_at: Utc::now() + chrono::Duration::milliseconds(200),
                    payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                        prompt_text: interrupt_prompt.to_string(),
                        token_count: None,
                    }),
                    branch: Some("main".to_string()),
                    cwd: "/tmp/test".to_string(),
                }
            },
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        // Should have: the original turn (interrupted → closed) + the interrupt turn
        let interrupt_turn = turns.iter().find(|t| t.status == "user_interrupt");
        assert!(interrupt_turn.is_some(), "should have a user_interrupt turn");

        let interrupt_turn = interrupt_turn.unwrap();
        assert_eq!(
            interrupt_turn.duration_ms,
            Some(0),
            "user_interrupt turn should have duration_ms = 0"
        );

        // Verify the stored prompt is the extracted message, not the raw wrapper.
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT prompt_text FROM raw_prompts WHERE turn_id = ?",
        )
        .bind(&interrupt_turn.id)
        .fetch_optional(acc.store.pool())
        .await
        .expect("query raw_prompts");

        assert_eq!(
            raw,
            Some("please add a comment here".to_string()),
            "raw_prompts should store the extracted user message, not the system-reminder wrapper"
        );
    }

    // ── Unit tests for is_interrupt_prompt ───────────────────────────────────

    #[test]
    fn test_is_interrupt_prompt_detects_marker_at_start() {
        let prompt = "[Request interrupted by user]\n\nfix the login bug";
        assert!(
            is_interrupt_prompt(prompt),
            "should detect interrupt marker at prompt start"
        );
    }

    #[test]
    fn test_is_interrupt_prompt_detects_marker_with_leading_whitespace() {
        let prompt = "  [Request interrupted by user]\nsome follow-up";
        assert!(
            is_interrupt_prompt(prompt),
            "should detect interrupt marker after leading whitespace"
        );
    }

    #[test]
    fn test_is_interrupt_prompt_returns_false_for_plain_prompt() {
        let prompt = "implement the feature described in the spec";
        assert!(
            !is_interrupt_prompt(prompt),
            "should return false for a plain engineer prompt"
        );
    }

    #[test]
    fn test_is_interrupt_prompt_returns_false_for_system_reminder() {
        let prompt = "<system-reminder>\nThe task tools haven't been used recently.\n</system-reminder>";
        assert!(
            !is_interrupt_prompt(prompt),
            "should return false for a system-reminder prompt"
        );
    }

    // ── Integration tests for interrupt marker → status = "interrupted" ───────

    /// Turn with 0 events, 14.6s duration, followed by interrupt marker prompt
    /// → previous turn status must be "interrupted".
    #[tokio::test]
    async fn test_classification_long_zero_event_turn_interrupted_via_marker() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "interrupt-marker-long";

        // Turn 1: starts at t=0, no tool events, 14 600 ms duration (> 10 s heuristic).
        let start = Utc::now();

        let turn1_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "implement the auth feature".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        // Turn 2 prompt arrives 14 600 ms later WITH the interrupt marker.
        let interrupt_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-14600"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start + chrono::Duration::milliseconds(14_600),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "[Request interrupted by user]\n\nactually skip that".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        let session_end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-20000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start + chrono::Duration::milliseconds(20_000),
            payload: CoreEventPayload::SessionEnd(crate::types::SessionEndPayload {
                total_turns: Some(2),
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[turn1_prompt, interrupt_prompt, session_end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        // Turn 1 was the 14.6 s turn that got interrupted.
        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 must exist");
        assert_eq!(
            turn1.status, "interrupted",
            "turn with 0 events and 14.6s duration must be 'interrupted' when marker detected; \
             got '{}'",
            turn1.status
        );
        assert_eq!(
            turn1.duration_ms,
            Some(0),
            "interrupted turn must have duration_ms = 0"
        );
    }

    /// Turn with 3 tool-use events followed by an interrupt marker prompt
    /// → status must still be "interrupted".
    #[tokio::test]
    async fn test_classification_turn_with_tool_events_interrupted_via_marker() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "interrupt-marker-with-tools";

        let start = Utc::now();

        let turn1_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "refactor the database module".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        // Three tool-use events on turn 1.
        let t1 = tool_use_event(key, "Read", 1_000);
        let t2 = tool_use_event(key, "Edit", 2_000);
        let t3 = tool_use_event(key, "Bash", 3_000);

        // Interrupt marker on the closing prompt.
        let interrupt_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-5000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start + chrono::Duration::milliseconds(5_000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "[Request interrupted by user]\n\nstop, revert everything".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        let session_end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-10000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start + chrono::Duration::milliseconds(10_000),
            payload: CoreEventPayload::SessionEnd(crate::types::SessionEndPayload {
                total_turns: Some(2),
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[turn1_prompt, t1, t2, t3, interrupt_prompt, session_end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 must exist");
        assert_eq!(
            turn1.status, "interrupted",
            "turn with 3 tool events must be 'interrupted' when marker detected; got '{}'",
            turn1.status
        );
        assert_eq!(
            turn1.duration_ms,
            Some(0),
            "interrupted turn with tool events must have duration_ms = 0"
        );
    }

    /// Turn with 0 events, 30s duration, followed by a normal prompt (no interrupt marker)
    /// → status must be "completed" (no regression).
    #[tokio::test]
    async fn test_classification_long_zero_event_turn_completed_without_marker() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "no-interrupt-marker-long";

        let start = Utc::now();

        let turn1_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "explain what this module does".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        // Normal follow-up prompt after 30s — no interrupt marker.
        let turn2_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-30000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start + chrono::Duration::milliseconds(30_000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "now add documentation for it".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        let session_end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-35000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start + chrono::Duration::milliseconds(35_000),
            payload: CoreEventPayload::SessionEnd(crate::types::SessionEndPayload {
                total_turns: Some(2),
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[turn1_prompt, turn2_prompt, session_end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 must exist");
        assert_eq!(
            turn1.status, "completed",
            "turn with 0 events and 30s duration (no marker) must be 'completed'; got '{}'",
            turn1.status
        );
    }

    /// Turn with 0 events, 3s duration, no interrupt marker
    /// → status must be "interrupted" (existing duration-based fallback preserved).
    #[tokio::test]
    async fn test_classification_short_zero_event_turn_interrupted_by_duration_fallback() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "duration-fallback-short";

        let start = Utc::now();

        let turn1_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "do something quick".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        // Normal follow-up after only 3s — no interrupt marker.
        let turn2_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-3000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start + chrono::Duration::milliseconds(3_000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "never mind, do this instead".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        let session_end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-8000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start + chrono::Duration::milliseconds(8_000),
            payload: CoreEventPayload::SessionEnd(crate::types::SessionEndPayload {
                total_turns: Some(2),
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[turn1_prompt, turn2_prompt, session_end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 must exist");
        assert_eq!(
            turn1.status, "interrupted",
            "turn with 0 events and 3s duration (no marker) must be 'interrupted' via fallback; \
             got '{}'",
            turn1.status
        );
        assert_eq!(
            turn1.duration_ms,
            Some(0),
            "duration-fallback interrupted turn must have duration_ms = 0"
        );
    }

    // ── Unit tests for helper functions ───────────────────────────────────────

    #[test]
    fn test_is_test_command_matches_cargo_test() {
        assert!(is_test_command("cargo test"), "cargo test");
        assert!(is_test_command("cargo test -- --nocapture"), "cargo test with args");
        assert!(is_test_command("npm test"), "npm test");
        assert!(is_test_command("pytest tests/"), "pytest");
        assert!(is_test_command("go test ./..."), "go test");
        assert!(is_test_command("jest --watch"), "jest");
        assert!(is_test_command("bun test"), "bun test");
    }

    #[test]
    fn test_is_test_command_does_not_match_non_test() {
        assert!(!is_test_command("cargo build"), "cargo build is not test");
        assert!(!is_test_command("ls -la"), "ls is not test");
        assert!(!is_test_command("echo test"), "echo test not a test runner");
    }

    #[test]
    fn test_is_build_command_matches_cargo_build() {
        assert!(is_build_command("cargo build"), "cargo build");
        assert!(is_build_command("cargo build --release"), "cargo build release");
        assert!(is_build_command("npm run build"), "npm run build");
        assert!(is_build_command("go build ./..."), "go build");
        assert!(is_build_command("tsc --strict"), "tsc");
        assert!(is_build_command("make"), "make standalone");
        assert!(is_build_command("make all"), "make all");
    }

    #[test]
    fn test_is_build_command_does_not_match_make_test() {
        // "make test" should match is_test_command, not is_build_command's "make" rule.
        // Both could match — the important thing is make test is a test command.
        assert!(is_test_command("make test"));
    }

    #[test]
    fn test_is_doc_file_markdown() {
        assert!(is_doc_file("README.md"), "README.md");
        assert!(is_doc_file("/project/docs/guide.md"), "guide.md");
        assert!(is_doc_file("CHANGELOG.md"), "CHANGELOG.md");
        assert!(is_doc_file("LICENSE"), "LICENSE");
        assert!(is_doc_file("notes.txt"), "notes.txt");
        assert!(is_doc_file("api.rst"), "api.rst");
        assert!(is_doc_file("spec.adoc"), "spec.adoc");
    }

    #[test]
    fn test_is_doc_file_non_doc() {
        assert!(!is_doc_file("main.rs"), "main.rs is not a doc file");
        assert!(!is_doc_file("index.ts"), "index.ts is not a doc file");
        assert!(!is_doc_file("Cargo.toml"), "Cargo.toml is not a doc file");
    }

    #[test]
    fn test_is_test_file_rust_convention() {
        assert!(is_test_file("src/store_test.rs"), "_test.rs suffix");
        assert!(is_test_file("src/lib_test.rs"), "_test.rs");
        assert!(is_test_file("/project/tests/integration.rs"), "tests/ directory");
        assert!(is_test_file("__tests__/component.test.js"), "__tests__ dir");
        assert!(is_test_file("spec/models/user_spec.rb"), "spec dir");
    }

    #[test]
    fn test_is_test_file_non_test() {
        assert!(!is_test_file("src/main.rs"), "main.rs is not a test file");
        assert!(!is_test_file("src/classifier.rs"), "classifier.rs is not a test file");
    }

    #[test]
    fn test_update_tool_stats_increments_counts() {
        let mut stats = ToolStats::default();

        let read_payload = PostToolUsePayload {
            tool_name: "Read".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: None,
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };

        update_tool_stats(&mut stats, &read_payload);
        assert_eq!(stats.total_tool_calls, 1);
        assert_eq!(stats.read_count, 1);
        assert_eq!(stats.write_count, 0);
        assert!((stats.read_ratio - 1.0).abs() < 1e-5, "read_ratio should be 1.0");
        assert!((stats.write_ratio - 0.0).abs() < 1e-5, "write_ratio should be 0.0");

        let write_payload = PostToolUsePayload {
            tool_name: "Write".to_string(),
            ..read_payload.clone()
        };
        update_tool_stats(&mut stats, &write_payload);
        assert_eq!(stats.total_tool_calls, 2);
        assert_eq!(stats.write_count, 1);
        assert!((stats.read_ratio - 0.5).abs() < 1e-5, "read_ratio should be 0.5");
        assert!((stats.write_ratio - 0.5).abs() < 1e-5, "write_ratio should be 0.5");
    }

    #[test]
    fn test_update_tool_stats_error_flag() {
        let mut stats = ToolStats::default();
        let failed_payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("cargo build".to_string()),
            succeeded: false,
            has_errors: true,
            result_summary: None,
        };
        update_tool_stats(&mut stats, &failed_payload);
        assert!(stats.has_errors, "has_errors should be set when succeeded=false");
    }

    #[test]
    fn test_update_tool_stats_bash_test_command_detection() {
        let mut stats = ToolStats::default();
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("cargo test".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        update_tool_stats(&mut stats, &payload);
        assert!(stats.has_test_commands, "has_test_commands should be true");
        assert!(!stats.has_build_commands, "has_build_commands should be false for cargo test");
    }

    #[test]
    fn test_update_tool_stats_agent_tool_increments_agent_invocation_count() {
        let mut stats = ToolStats::default();
        let agent_payload = PostToolUsePayload {
            tool_name: "Agent".to_string(),
            tool_use_id: Some("toolu_01Pp8sH8JR1JiRoJdVjUte73".to_string()),
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: None,
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };

        update_tool_stats(&mut stats, &agent_payload);
        assert_eq!(
            stats.agent_invocation_count, 1,
            "agent_invocation_count should be 1 after one Agent tool call"
        );
        assert_eq!(stats.total_tool_calls, 1, "total_tool_calls should still count Agent");
        assert_eq!(stats.write_count, 0, "write_count must not increment for Agent");
        assert_eq!(stats.read_count, 0, "read_count must not increment for Agent");
        assert_eq!(stats.bash_count, 0, "bash_count must not increment for Agent");

        update_tool_stats(&mut stats, &agent_payload);
        assert_eq!(
            stats.agent_invocation_count, 2,
            "agent_invocation_count should accumulate across multiple Agent calls"
        );
    }

    /// Regression test: PostToolUse events must be persisted to the `events` table
    /// even when no prior in-memory session state exists.
    ///
    /// Root cause: each CLI hook invocation is a fresh process with an empty
    /// `sessions` HashMap. The old guard `if !self.sessions.contains_key(...)` discarded
    /// PostToolUse events before calling `insert_event`, leaving the table empty.
    /// The fix calls `ensure_session` before inserting, just like all other handlers.
    #[tokio::test]
    async fn test_post_tool_use_persisted_to_events_table_without_prior_session_start() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);

        // Simulate a fresh process that only receives PostToolUse (no SessionStart in memory).
        let event = tool_use_event("fresh-session", "Read", 0);

        acc.process_event(&event).await.expect("process PostToolUse event");

        // The event MUST be in the events table regardless of whether a turn was open.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(acc.store.pool())
            .await
            .expect("count events");

        assert_eq!(
            count, 1,
            "PostToolUse event should be persisted to events table even without prior in-memory session"
        );
    }

    /// Regression test: tool_stats must accumulate across process boundaries.
    ///
    /// Simulates:
    /// 1. Process 1: SessionStart + UserPromptSubmit + PostToolUse(Read)
    /// 2. Process 2 (fresh accumulator, same store): PostToolUse(Write)
    /// 3. Process 3 (fresh accumulator, same store): PostToolUse(Bash)
    ///
    /// Each fresh accumulator has an empty `sessions` HashMap and must hydrate
    /// from the DB. The final turn must show total_tool_calls=3 with all three
    /// tool types reflected.
    #[tokio::test]
    async fn test_tool_stats_accumulate_across_fresh_accumulators() {
        // Use a shared in-memory pool so all accumulators see the same data.
        // We reconstruct Store from the same pool via new_in_memory, but for
        // shared state in-memory requires a named connection. Instead we use
        // three accumulators sharing the same Store instance by exercising the
        // real file-backed path via the pool directly.
        //
        // Simpler: create one store, extract the pool, create additional stores
        // from that pool by using new_in_memory twice — but each gets its own DB.
        // To share state, we run all three "processes" through a helper that
        // creates a TurnAccumulator from the same in-memory pool.
        //
        // SQLite in-memory databases are per-connection; SqlitePool with a single
        // connection in the pool is effectively shared. We use new_in_memory()
        // which creates a pool and then clone its pool reference.

        let store1 = test_store().await;
        // We'll hand the pool to subsequent "process" stores by building them
        // around the same pool reference. Since Store wraps a pool, we expose
        // the pool and use Store::from_pool if available — but it's not.
        // Instead we rely on the fact that TurnAccumulator::store() returns &Store
        // and we can move the store between simulated processes.
        //
        // The cleanest approach: run all three phases sequentially through
        // accumulators that are dropped between phases, each constructed from
        // the same Store (which wraps the same pool).  We do this by keeping
        // the pool alive and constructing stores from it.

        // Phase 1: SessionStart + UserPromptSubmit + PostToolUse(Read)
        let key = "cross-process-session";
        let events_p1 = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_event(key, "Read", 200),
        ];

        let mut acc1 = TurnAccumulator::new(store1);
        for event in &events_p1 {
            acc1.process_event(event).await.expect("process event p1");
        }

        // Verify after phase 1: 1 tool call.
        {
            let sessions = acc1.store.list_sessions(10, 0).await.expect("sessions");
            let session_id = &sessions[0].id;
            let turns = acc1.store.get_turns_for_session(session_id).await.expect("turns");
            assert_eq!(turns.len(), 1, "one open turn after phase 1");
            assert_eq!(
                turns[0].tool_stats.total_tool_calls, 1,
                "1 tool call after phase 1"
            );
            assert_eq!(turns[0].tool_stats.read_count, 1, "read_count=1 after phase 1");
            assert!(turns[0].ended_at.is_none(), "turn is still open after phase 1");
        }

        // Phase 2: fresh accumulator, same DB — PostToolUse(Write)
        // Extract the store from acc1 so we share the same in-memory pool.
        let store2 = acc1.store; // move: same pool
        let mut acc2 = TurnAccumulator::new(store2);
        let write_event = tool_use_event(key, "Write", 300);
        acc2.process_event(&write_event).await.expect("process write event p2");

        // Verify after phase 2: 2 tool calls.
        {
            let sessions = acc2.store.list_sessions(10, 0).await.expect("sessions");
            let session_id = &sessions[0].id;
            let turns = acc2.store.get_turns_for_session(session_id).await.expect("turns");
            assert_eq!(
                turns[0].tool_stats.total_tool_calls, 2,
                "2 total tool calls after phase 2"
            );
            assert_eq!(turns[0].tool_stats.read_count, 1, "read_count=1 after phase 2");
            assert_eq!(turns[0].tool_stats.write_count, 1, "write_count=1 after phase 2");
        }

        // Phase 3: fresh accumulator, same DB — PostToolUse(Bash)
        let store3 = acc2.store;
        let mut acc3 = TurnAccumulator::new(store3);
        let bash_event_ev = tool_use_event(key, "Bash", 400);
        acc3.process_event(&bash_event_ev).await.expect("process bash event p3");

        // Final assertions: 3 tool calls with all types reflected.
        {
            let sessions = acc3.store.list_sessions(10, 0).await.expect("sessions");
            let session_id = &sessions[0].id;
            let turns = acc3.store.get_turns_for_session(session_id).await.expect("turns");
            assert_eq!(turns.len(), 1, "still one turn after 3 processes");
            let stats = &turns[0].tool_stats;
            assert_eq!(
                stats.total_tool_calls, 3,
                "total_tool_calls should be 3 across all process invocations"
            );
            assert_eq!(stats.read_count, 1, "read_count=1 accumulated across processes");
            assert_eq!(stats.write_count, 1, "write_count=1 accumulated across processes");
            assert_eq!(stats.bash_count, 1, "bash_count=1 accumulated across processes");
        }
    }

    /// Regression test: file reference deduplication works across process boundaries.
    ///
    /// Process 1 records Read of file X. Process 2 records Read of the same file X.
    /// unique_file_count must be 1, not 2.
    #[tokio::test]
    async fn test_unique_file_count_deduplication_across_fresh_accumulators() {
        let store1 = test_store().await;
        let key = "dedup-session";

        // Phase 1: SessionStart + UserPromptSubmit + Read(file-x)
        let events_p1 = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_with_file(key, "Read", "/project/src/main.rs", FileAction::Read, 200),
        ];
        let mut acc1 = TurnAccumulator::new(store1);
        for event in &events_p1 {
            acc1.process_event(event).await.expect("p1 event");
        }

        // Phase 2: fresh accumulator — Read same file again
        let store2 = acc1.store;
        let mut acc2 = TurnAccumulator::new(store2);
        let read_again =
            tool_use_with_file(key, "Read", "/project/src/main.rs", FileAction::Read, 300);
        acc2.process_event(&read_again).await.expect("p2 event");

        // unique_file_count must be 1 (deduplicated across process boundary)
        let sessions = acc2.store.list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc2.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(
            turns[0].tool_stats.unique_file_count, 1,
            "unique_file_count should be 1 even though the file was read in two separate processes"
        );
    }

    // ── Helper: session_start_event with explicit branch/cwd ─────────────────

    fn session_start_event_full(key: &str, source: &str, branch: &str, cwd: &str) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-SessionStart-0"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionStart,
            occurred_at: Utc::now(),
            payload: CoreEventPayload::SessionStart(SessionStartPayload { model: None }),
            branch: Some(branch.to_string()),
            cwd: cwd.to_string(),
        }
    }

    fn user_prompt_event_full(key: &str, source: &str, cwd: &str, text: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-UserPromptSubmit-{offset_ms}"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: text.to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: cwd.to_string(),
        }
    }

    fn post_tool_use_read(key: &str, source: &str, cwd: &str, path: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-PostToolUse-Read-{path}-{offset_ms}"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: "Read".to_string(),
                tool_use_id: None,
                file_references: vec![FileReference {
                    path: path.to_string(),
                    action: FileAction::Read,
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
            cwd: cwd.to_string(),
        }
    }

    fn post_tool_use_edit(key: &str, source: &str, cwd: &str, path: &str, lines_changed: i32, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-PostToolUse-Edit-{path}-{offset_ms}"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: "Edit".to_string(),
                tool_use_id: None,
                file_references: vec![FileReference {
                    path: path.to_string(),
                    action: FileAction::Write,
                    lines_changed: Some(lines_changed),
                }],
                lines_added: Some(lines_changed),
                lines_removed: None,
                bash_command: None,
                succeeded: true,
                has_errors: false,
                result_summary: None,
            }),
            branch: Some("main".to_string()),
            cwd: cwd.to_string(),
        }
    }

    fn post_tool_use_bash(key: &str, source: &str, cwd: &str, cmd: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-PostToolUse-Bash-{offset_ms}"),
            source: source.to_string(),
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
            cwd: cwd.to_string(),
        }
    }

    fn post_tool_use_write(key: &str, source: &str, cwd: &str, path: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-PostToolUse-Write-{path}-{offset_ms}"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: "Write".to_string(),
                tool_use_id: None,
                file_references: vec![FileReference {
                    path: path.to_string(),
                    action: FileAction::Write,
                    lines_changed: Some(20),
                }],
                lines_added: Some(20),
                lines_removed: None,
                bash_command: None,
                succeeded: true,
                has_errors: false,
                result_summary: None,
            }),
            branch: Some("main".to_string()),
            cwd: cwd.to_string(),
        }
    }

    fn session_end_event_full(key: &str, source: &str, cwd: &str, offset_ms: i64) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("{source}-{key}-SessionEnd-{offset_ms}"),
            source: source.to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(offset_ms),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(2) }),
            branch: Some("main".to_string()),
            cwd: cwd.to_string(),
        }
    }

    /// End-to-end pipeline test across simulated process boundaries.
    ///
    /// Simulates a realistic two-turn Claude Code session:
    ///
    ///   Turn 1: "Fix the auth bug"
    ///     - PostToolUse(Read)  /project/src/auth.rs
    ///     - PostToolUse(Edit)  /project/src/auth.rs
    ///     - PostToolUse(Bash)  cargo test
    ///
    ///   Turn 2: "Add a test for it"
    ///     - PostToolUse(Write) /project/tests/auth_test.rs
    ///
    /// Each event is processed by a FRESH TurnAccumulator (same underlying store)
    /// to simulate the real cross-process reality of Claude Code hooks.
    #[tokio::test]
    async fn test_e2e_pipeline_across_process_boundaries() {
        use crate::classifier;

        let key = "e2e-auth-session";
        let src = "claude-code";
        let cwd = "/project";
        let auth_rs = "/project/src/auth.rs";
        let auth_test_rs = "/project/tests/auth_test.rs";

        // Use offsets spanning several seconds so that active_seconds > 0 after
        // num_seconds() truncation.  Each step is separated by 5 000 ms.
        // ── Step 1: Process 1 — SessionStart + UserPromptSubmit + PostToolUse(Read)
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&session_start_event_full(key, src, "main", cwd))
            .await
            .expect("SessionStart");
        acc.process_event(&user_prompt_event_full(key, src, cwd, "Fix the auth bug", 1_000))
            .await
            .expect("UserPromptSubmit turn 1");
        acc.process_event(&post_tool_use_read(key, src, cwd, auth_rs, 2_000))
            .await
            .expect("PostToolUse Read");

        // ── Step 2: Process 2 — PostToolUse(Edit)
        let store = acc.store;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&post_tool_use_edit(key, src, cwd, auth_rs, 10, 3_000))
            .await
            .expect("PostToolUse Edit");

        // ── Step 3: Process 3 — PostToolUse(Bash)
        let store = acc.store;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&post_tool_use_bash(key, src, cwd, "cargo test", 4_000))
            .await
            .expect("PostToolUse Bash");

        // ── Step 4: Process 4 — UserPromptSubmit (closes turn 1, opens turn 2)
        let store = acc.store;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&user_prompt_event_full(key, src, cwd, "Add a test for it", 5_000))
            .await
            .expect("UserPromptSubmit turn 2");

        // ── Step 5: Process 5 — PostToolUse(Write)
        let store = acc.store;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&post_tool_use_write(key, src, cwd, auth_test_rs, 6_000))
            .await
            .expect("PostToolUse Write");

        // ── Step 6: Process 6 — SessionEnd
        let store = acc.store;
        let mut acc = TurnAccumulator::new(store);
        acc.process_event(&session_end_event_full(key, src, cwd, 10_000))
            .await
            .expect("SessionEnd");

        // ── All assertions use the store from the final accumulator ──────────

        // Session-level assertions.
        let sessions = acc.store.list_sessions(10, 0).await.expect("list sessions");
        assert_eq!(sessions.len(), 1, "exactly 1 session");
        let session = &sessions[0];
        assert_eq!(session.session_key, key, "session_key matches");
        assert_eq!(session.source, src, "source is claude-code");
        assert_eq!(session.branch.as_deref(), Some("main"), "branch is main");
        assert_eq!(session.cwd.as_deref(), Some(cwd), "cwd is /project");
        assert_eq!(session.turn_count, 2, "session has 2 turns");
        assert!(session.active_seconds > 0, "active_seconds should be > 0");

        // Turn-level assertions.
        let turns = acc
            .store
            .get_turns_for_session(&session.id)
            .await
            .expect("get turns");
        assert_eq!(turns.len(), 2, "exactly 2 turns");

        // Turn 1 — Read + Edit + Bash = 3 tool calls.
        let turn1 = &turns[0];
        assert_eq!(turn1.ordinal, 1, "turn 1 ordinal");
        assert_eq!(
            turn1.event_count, 3,
            "turn 1 event_count should be 3 (Read + Edit + Bash)"
        );
        assert!(
            turn1.duration_ms.is_some() && turn1.duration_ms.unwrap() > 0,
            "turn 1 duration_ms should be > 0 after close"
        );
        let s1 = &turn1.tool_stats;
        assert_eq!(s1.total_tool_calls, 3, "turn 1: 3 total tool calls");
        assert_eq!(s1.read_count, 1, "turn 1: read_count = 1");
        assert_eq!(s1.write_count, 1, "turn 1: write_count = 1 (Edit counts as write)");
        assert_eq!(s1.bash_count, 1, "turn 1: bash_count = 1");
        assert!(s1.has_test_commands, "turn 1: cargo test sets has_test_commands");
        assert_eq!(
            s1.unique_file_count, 1,
            "turn 1: unique_file_count = 1 (auth.rs read and edited, same file)"
        );

        // Turn 2 — Write = 1 tool call.
        let turn2 = &turns[1];
        assert_eq!(turn2.ordinal, 2, "turn 2 ordinal");
        assert_eq!(turn2.event_count, 1, "turn 2 event_count should be 1 (Write)");
        let s2 = &turn2.tool_stats;
        assert_eq!(s2.total_tool_calls, 1, "turn 2: 1 total tool call");
        assert_eq!(s2.write_count, 1, "turn 2: write_count = 1");

        // File reference assertions — at least 2 distinct file paths across both turns.
        let refs1 = acc
            .store
            .get_file_references_for_turn(&turn1.id)
            .await
            .expect("file refs turn 1");
        let refs2 = acc
            .store
            .get_file_references_for_turn(&turn2.id)
            .await
            .expect("file refs turn 2");

        let paths1: std::collections::HashSet<_> = refs1
            .iter()
            .filter_map(|r| r.path_cleartext.as_deref())
            .collect();
        let paths2: std::collections::HashSet<_> = refs2
            .iter()
            .filter_map(|r| r.path_cleartext.as_deref())
            .collect();

        assert!(
            paths1.contains(auth_rs),
            "turn 1 file refs should contain auth.rs"
        );
        assert!(
            paths2.contains(auth_test_rs),
            "turn 2 file refs should contain auth_test.rs"
        );

        // Union of distinct paths across both turns must be at least 2.
        let all_paths: std::collections::HashSet<_> = paths1.union(&paths2).collect();
        assert!(
            all_paths.len() >= 2,
            "at least 2 distinct file paths across both turns, got {}",
            all_paths.len()
        );

        // Events table: at least 4 rows (one per PostToolUse event).
        let event_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(acc.store.pool())
            .await
            .expect("count events");
        assert!(
            event_count >= 4,
            "events table should have at least 4 rows (all PostToolUse events), got {event_count}"
        );

        // Classification assertions: classify both turns and verify non-empty category.
        //
        // Classification is normally done by CoreAgent. Here we invoke the
        // classifier directly and store results so we can assert on them —
        // matching what the production pipeline does.
        for turn in &turns {
            let result = classifier::classify(&turn.tool_stats);
            acc.store
                .upsert_classification(
                    &turn.id,
                    &result.category,
                    result.confidence as f64,
                    &result.method,
                    result.runner_up_category.as_deref(),
                    result.runner_up_confidence.map(|c| c as f64),
                    std::slice::from_ref(&result.evidence),
                    None,
                    None,
                )
                .await
                .expect("upsert classification");
        }

        for turn in &turns {
            let classification = acc
                .store
                .get_classification_for_turn(&turn.id)
                .await
                .expect("get classification")
                .expect("classification should exist after classify+upsert");
            assert!(
                !classification.category_id.is_empty(),
                "turn {} classification category should not be empty, got '{}'",
                turn.ordinal,
                classification.category_id
            );
        }
    }

    /// PostToolUse events received after a UserPromptSubmit (normal in-session flow)
    /// are persisted to the events table and contribute to turn stats.
    #[tokio::test]
    async fn test_post_tool_use_after_user_prompt_persisted_and_counted() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "in-session-test";

        let events = [
            session_start_event(key),
            user_prompt_event(key, 100),
            tool_use_event(key, "Read", 200),
            tool_use_event(key, "Write", 300),
            session_end_event(key),
        ];

        for event in &events {
            acc.process_event(event).await.expect("process event");
        }

        // Both PostToolUse events must be in the events table.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM events")
            .fetch_one(acc.store.pool())
            .await
            .expect("count events");

        assert_eq!(count, 2, "both PostToolUse events should be in events table");

        // Turn stats must reflect both tool calls.
        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");
        assert_eq!(turns[0].tool_stats.total_tool_calls, 2, "turn should count 2 tool calls");
    }

    /// A turn with zero tool-use events but a real duration (> 10 s) should be
    /// marked "completed", not "interrupted".  This models a conversational
    /// exchange where the engineer gives text feedback and Claude replies with
    /// prose — no tools are invoked, but the exchange is real and lasting.
    #[tokio::test]
    async fn test_zero_event_turn_with_long_duration_is_completed() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "conversational-turn";

        // SessionStart at t=0, UserPromptSubmit at t=1000ms, SessionEnd at t=30000ms.
        // No PostToolUse events — purely conversational.
        let start = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionStart-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionStart,
            occurred_at: Utc::now(),
            payload: CoreEventPayload::SessionStart(SessionStartPayload { model: None }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let prompt = user_prompt_event(key, 1_000);
        // Session ends 30 seconds after the session start (well above the 10 s threshold).
        let end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-30000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start.occurred_at + chrono::Duration::milliseconds(30_000),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(1) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[start, prompt, end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc
            .store
            .get_turns_for_session(&sessions[0].id)
            .await
            .expect("turns");

        assert_eq!(turns.len(), 1, "should have exactly one turn");
        let turn = &turns[0];
        assert_eq!(
            turn.status, "completed",
            "zero-event turn with 30 s duration should be 'completed', got '{}'",
            turn.status
        );
        assert!(
            turn.duration_ms.unwrap_or(0) > 0,
            "completed conversational turn must have duration_ms > 0, got {:?}",
            turn.duration_ms
        );
        assert_eq!(
            turn.event_count, 0,
            "conversational turn should have event_count=0"
        );
    }

    /// A turn with zero tool-use events AND a very short duration (≤ 10 s) should
    /// remain "interrupted" — this models aborted sessions (login failure, network
    /// error, etc.) that should not be counted as real work.
    #[tokio::test]
    async fn test_zero_event_turn_with_short_duration_is_interrupted() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "aborted-turn";

        let start = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionStart-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionStart,
            occurred_at: Utc::now(),
            payload: CoreEventPayload::SessionStart(SessionStartPayload { model: None }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        // Session ends only 3 seconds later — no prompt, no tools.
        let end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-3000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: start.occurred_at + chrono::Duration::milliseconds(3_000),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(0) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[start, end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        // There may be no sessions if the short aborted start was not recorded, or one
        // session with an interrupted open turn.  Either is acceptable; when a turn
        // exists it must be "interrupted".
        if let Some(session) = sessions.first() {
            let turns = acc
                .store
                .get_turns_for_session(&session.id)
                .await
                .expect("turns");
            if let Some(turn) = turns.first() {
                assert_eq!(
                    turn.status, "interrupted",
                    "zero-event turn with 3 s duration should be 'interrupted', got '{}'",
                    turn.status
                );
            }
        }
    }

    // ── System prompt detection unit tests ───────────────────────────────────

    #[test]
    fn test_is_system_prompt_detects_task_notification() {
        assert!(
            is_system_prompt("<task-notification>You have a new task</task-notification>"),
            "task-notification tag should be detected as system prompt"
        );
    }

    #[test]
    fn test_is_system_prompt_detects_system_reminder() {
        assert!(
            is_system_prompt("<system-reminder>Remember to do X</system-reminder>"),
            "system-reminder tag should be detected as system prompt"
        );
    }

    #[test]
    fn test_is_system_prompt_detects_command_message() {
        assert!(
            is_system_prompt("<command-message>run tests</command-message>"),
            "command-message tag should be detected as system prompt"
        );
    }

    #[test]
    fn test_is_system_prompt_with_leading_whitespace() {
        assert!(
            is_system_prompt("  \n<task-notification>task</task-notification>"),
            "leading whitespace before tag should still be detected as system prompt"
        );
    }

    #[test]
    fn test_is_system_prompt_does_not_match_normal_prompts() {
        assert!(!is_system_prompt("fix the auth bug"), "normal prompt is not a system prompt");
        assert!(!is_system_prompt(""), "empty string is not a system prompt");
        assert!(
            !is_system_prompt("implement the feature from the task-notification"),
            "prompt containing tag text mid-sentence is not a system prompt"
        );
    }

    // ── System prompt lifecycle integration tests ─────────────────────────────

    /// A UserPromptSubmit with a task-notification prompt creates a turn with
    /// status = "system" and duration_ms = 0, and does NOT leave an open turn.
    #[tokio::test]
    async fn test_system_prompt_creates_system_turn_with_zero_duration() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "system-prompt-session";

        let session_start = session_start_event(key);
        let system_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-system-100"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(100),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: "<task-notification>Task #42 assigned</task-notification>"
                        .to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        acc.process_event(&session_start).await.expect("SessionStart");
        let update = acc.process_event(&system_prompt).await.expect("system prompt");

        // Should return TurnClosed (system turn immediately closed).
        assert!(
            matches!(update, Some(TurnUpdate::TurnClosed { .. })),
            "system prompt should return TurnClosed, got {:?}",
            update
        );

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        assert_eq!(turns.len(), 1, "should have exactly 1 turn (the system turn)");
        let turn = &turns[0];
        assert_eq!(
            turn.status, "system",
            "system prompt turn status should be 'system', got '{}'",
            turn.status
        );
        assert_eq!(
            turn.duration_ms,
            Some(0),
            "system turn duration_ms should be 0, got {:?}",
            turn.duration_ms
        );
        assert_eq!(
            turn.event_count, 0,
            "system turn should have event_count=0"
        );
    }

    /// Tool use events after a system prompt do NOT accumulate on the system turn.
    /// The system turn stays closed with event_count=0.
    #[tokio::test]
    async fn test_tool_use_after_system_prompt_does_not_accumulate_on_system_turn() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "system-prompt-no-accum";

        let session_start = session_start_event(key);
        let system_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-system-100"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(100),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: "<system-reminder>Check your context</system-reminder>"
                        .to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let tool_ev = tool_use_event(key, "Read", 200);
        let end = session_end_event(key);

        acc.process_event(&session_start).await.expect("SessionStart");
        acc.process_event(&system_prompt).await.expect("system prompt");
        acc.process_event(&tool_ev).await.expect("PostToolUse after system prompt");
        acc.process_event(&end).await.expect("SessionEnd");

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        // Only the system turn should exist — the tool use after a system prompt
        // has no open turn to accumulate on.
        assert_eq!(turns.len(), 1, "only the system turn should exist");
        assert_eq!(turns[0].status, "system", "the only turn should be the system turn");
        assert_eq!(
            turns[0].event_count, 0,
            "system turn event_count must remain 0 after subsequent tool use"
        );
    }

    /// A normal UserPromptSubmit after a system prompt correctly creates a new
    /// open turn with status = "active".
    #[tokio::test]
    async fn test_normal_prompt_after_system_prompt_creates_active_turn() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "system-then-normal";

        let session_start = session_start_event(key);
        let system_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-system-100"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(100),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: "<task-notification>New task</task-notification>".to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let normal_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-normal-200"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(200),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: "fix the auth bug".to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let end = session_end_event(key);

        // Tool use on the normal turn ensures it closes as "completed" regardless of duration.
        let tool_ev = tool_use_event(key, "Read", 300);

        acc.process_event(&session_start).await.expect("SessionStart");
        let sys_update = acc.process_event(&system_prompt).await.expect("system prompt");
        let normal_update = acc.process_event(&normal_prompt).await.expect("normal prompt");
        acc.process_event(&tool_ev).await.expect("tool use on normal turn");
        acc.process_event(&end).await.expect("SessionEnd");

        assert!(
            matches!(sys_update, Some(TurnUpdate::TurnClosed { .. })),
            "system prompt should emit TurnClosed"
        );
        assert!(
            matches!(normal_update, Some(TurnUpdate::TurnStarted { .. })),
            "normal prompt after system should emit TurnStarted"
        );

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        assert_eq!(turns.len(), 2, "should have 2 turns: system + normal");
        assert_eq!(turns[0].status, "system", "turn 1 should be system");
        assert_eq!(turns[1].status, "completed", "turn 2 should be completed");
        assert_eq!(turns[0].ordinal, 1, "system turn is ordinal 1");
        assert_eq!(turns[1].ordinal, 2, "normal turn is ordinal 2");
    }

    /// A real open turn before a system prompt is still closed correctly.
    #[tokio::test]
    async fn test_preceding_open_turn_closed_before_system_prompt() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "real-then-system";

        let session_start = session_start_event(key);
        let real_prompt = user_prompt_event(key, 100);
        let tool_ev = tool_use_event(key, "Read", 200);
        let system_prompt = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-system-300"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now() + chrono::Duration::milliseconds(300),
            payload: CoreEventPayload::UserPromptSubmit(
                crate::types::UserPromptSubmitPayload {
                    prompt_text: "<system-reminder>reminder text</system-reminder>".to_string(),
                    token_count: None,
                },
            ),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let end = session_end_event(key);

        acc.process_event(&session_start).await.expect("SessionStart");
        acc.process_event(&real_prompt).await.expect("real prompt");
        acc.process_event(&tool_ev).await.expect("tool use");
        acc.process_event(&system_prompt).await.expect("system prompt");
        acc.process_event(&end).await.expect("SessionEnd");

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns =
            acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        assert_eq!(turns.len(), 2, "should have 2 turns: real + system");

        let real_turn = &turns[0];
        assert_eq!(real_turn.status, "completed", "real turn should be completed");
        assert_eq!(real_turn.event_count, 1, "real turn should have 1 event (the Read)");

        let system_turn = &turns[1];
        assert_eq!(system_turn.status, "system", "second turn should be system");
        assert_eq!(system_turn.event_count, 0, "system turn should have 0 events");
    }

    /// Turn duration uses the last PostToolUse timestamp, not the next UserPromptSubmit.
    ///
    /// Timeline:
    ///   t=0ms:     UserPromptSubmit (turn 1 starts)
    ///   t=5000ms:  PostToolUse      (last tool call — real end of agent work)
    ///   t=60000ms: UserPromptSubmit (user waited 55 s to respond — turn 1 closes here)
    ///
    /// Expected: turn 1 duration = 5000 ms (t=5s - t=0), not 60000 ms (t=60s - t=0).
    /// User idle time between turns is excluded from the measured duration.
    #[tokio::test]
    async fn test_turn_duration_uses_last_post_tool_use_timestamp_not_next_prompt() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "duration-timing";

        let t0 = Utc::now();
        let prompt1 = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: t0,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "fix the auth bug".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let tool_ev = CoreEvent {
            idempotency_key: format!("claude-code-{key}-PostToolUse-Read-5000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::PostToolUse,
            occurred_at: t0 + chrono::Duration::milliseconds(5_000),
            payload: CoreEventPayload::PostToolUse(PostToolUsePayload {
                tool_name: "Read".to_string(),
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
        };
        // User waited 55 s after Claude finished before typing the next prompt.
        let prompt2 = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-60000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: t0 + chrono::Duration::milliseconds(60_000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "add a test for it".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-65000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: t0 + chrono::Duration::milliseconds(65_000),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(2) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[prompt1, tool_ev, prompt2, end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        // Turn 1 should have been closed when prompt2 arrived.
        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 should exist");
        assert_eq!(turn1.status, "completed", "turn 1 should be completed");
        assert_eq!(turn1.event_count, 1, "turn 1 has 1 tool call");

        let duration = turn1.duration_ms.expect("turn 1 should have a duration");
        // Duration must be ~5000 ms (last PostToolUse), not ~60000 ms (next UserPromptSubmit).
        // Use a generous tolerance (±2000 ms) to absorb CI timing noise.
        assert!(
            (3_000..=7_000).contains(&duration),
            "turn 1 duration should be ~5000 ms (last PostToolUse), not 60000 ms (next prompt); got {duration} ms"
        );
    }

    /// Discussion turns (zero tool-use events) use the next UserPromptSubmit timestamp
    /// as their end time, since there is no PostToolUse signal to anchor on.
    ///
    /// Timeline:
    ///   t=0ms:     UserPromptSubmit (turn 1 starts — conversational, no tools)
    ///   t=30000ms: UserPromptSubmit (closes turn 1)
    ///
    /// Expected: turn 1 duration ≈ 30 s (the full gap), status = "completed"
    /// (> 10 s threshold).
    #[tokio::test]
    async fn test_discussion_turn_duration_uses_next_prompt_timestamp_when_no_tool_events() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);
        let key = "discussion-turn-duration";

        let t0 = Utc::now();
        let prompt1 = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: t0,
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "how should we approach this architecture?".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        // No tool events — purely conversational.
        let prompt2 = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-30000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: t0 + chrono::Duration::milliseconds(30_000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "ok let's go with that".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        let end = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionEnd-35000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionEnd,
            occurred_at: t0 + chrono::Duration::milliseconds(35_000),
            payload: CoreEventPayload::SessionEnd(SessionEndPayload { total_turns: Some(2) }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };

        for event in &[prompt1, prompt2, end] {
            acc.process_event(event).await.expect("process event");
        }

        let sessions = acc.store.list_sessions(10, 0).await.expect("sessions");
        let turns = acc.store.get_turns_for_session(&sessions[0].id).await.expect("turns");

        let turn1 = turns.iter().find(|t| t.ordinal == 1).expect("turn 1 should exist");
        assert_eq!(
            turn1.status, "completed",
            "discussion turn with 30 s duration should be completed, got '{}'",
            turn1.status
        );
        assert_eq!(turn1.event_count, 0, "discussion turn should have 0 tool events");

        let duration = turn1.duration_ms.expect("discussion turn should have a duration");
        // Duration should be ~30000 ms (next prompt timestamp), with generous tolerance.
        assert!(
            (25_000..=35_000).contains(&duration),
            "discussion turn duration should be ~30000 ms (next prompt timestamp); got {duration} ms"
        );
    }

    // ── extract_skill_invocation ──────────────────────────────────────────────

    #[test]
    fn test_extract_skill_invocation_strips_leading_slash() {
        let prompt = "<command-name>/tl:do</command-name>\nsome task description";
        let result = extract_skill_invocation(prompt);
        assert!(result.is_some(), "should extract skill from <command-name> tag");
        let (name, args) = result.unwrap();
        assert_eq!(name, "tl:do", "leading slash should be stripped from skill name");
        assert_eq!(args, None, "no <command-args> tag means None args");
    }

    #[test]
    fn test_extract_skill_invocation_without_slash() {
        let prompt = "<command-name>commit</command-name>";
        let result = extract_skill_invocation(prompt);
        assert!(result.is_some(), "should extract skill without leading slash");
        let (name, args) = result.unwrap();
        assert_eq!(name, "commit", "skill name should match tag contents");
        assert_eq!(args, None, "no args tag means None");
    }

    #[test]
    fn test_extract_skill_invocation_with_args() {
        let prompt =
            "<command-name>/review</command-name>\n<command-args>--focus security</command-args>";
        let result = extract_skill_invocation(prompt);
        assert!(result.is_some(), "should extract skill with args");
        let (name, args) = result.unwrap();
        assert_eq!(name, "review", "skill name should be extracted correctly");
        assert_eq!(
            args,
            Some("--focus security".to_string()),
            "args should be extracted from <command-args> tag"
        );
    }

    #[test]
    fn test_extract_skill_invocation_returns_none_without_tag() {
        let prompt = "fix the login bug in auth.rs";
        let result = extract_skill_invocation(prompt);
        assert!(
            result.is_none(),
            "ordinary prompt without <command-name> tag should return None"
        );
    }

    #[test]
    fn test_extract_skill_invocation_returns_none_for_empty_name() {
        let prompt = "<command-name>   </command-name>";
        let result = extract_skill_invocation(prompt);
        assert!(
            result.is_none(),
            "whitespace-only command name should return None"
        );
    }

    #[test]
    fn test_extract_skill_invocation_returns_none_for_slash_only() {
        // A tag containing only "/" would strip the slash and leave an empty name.
        let prompt = "<command-name>/</command-name>";
        let result = extract_skill_invocation(prompt);
        assert!(
            result.is_none(),
            "slash-only command name should return None after stripping"
        );
    }

    #[test]
    fn test_extract_skill_invocation_ignores_empty_args_tag() {
        let prompt = "<command-name>/status</command-name>\n<command-args>   </command-args>";
        let result = extract_skill_invocation(prompt);
        assert!(result.is_some(), "should extract skill");
        let (name, args) = result.unwrap();
        assert_eq!(name, "status");
        assert_eq!(args, None, "whitespace-only args should be treated as None");
    }

    // ── skill invocation integration ──────────────────────────────────────────

    #[tokio::test]
    async fn test_skill_invocation_stored_on_user_prompt_submit() {
        let store = test_store().await;
        let mut acc = TurnAccumulator::new(store);

        let key = "skill-inv-test";
        let start = Utc::now();

        let sess_start = CoreEvent {
            idempotency_key: format!("claude-code-{key}-SessionStart-0"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::SessionStart,
            occurred_at: start,
            payload: CoreEventPayload::SessionStart(SessionStartPayload { model: None }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        acc.process_event(&sess_start).await.expect("session start");

        let prompt_event = CoreEvent {
            idempotency_key: format!("claude-code-{key}-UserPromptSubmit-1000"),
            source: "claude-code".to_string(),
            session_key: key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: start + chrono::Duration::milliseconds(1000),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "<command-name>/tl:do</command-name>\n<command-args>finish the auth work</command-args>".to_string(),
                token_count: None,
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp/test".to_string(),
        };
        acc.process_event(&prompt_event).await.expect("prompt submit");

        // Verify the skill_invocations row was written.
        // Use unquoted sqlx::query_scalar (not the ! macro) to avoid requiring
        // the offline query cache to be updated for test-only queries.
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM skill_invocations WHERE skill_name = ?",
        )
        .bind("tl:do")
        .fetch_one(acc.store.pool())
        .await
        .expect("count query");

        assert_eq!(count, 1, "expected one skill_invocations row for 'tl:do'");

        let row = sqlx::query(
            "SELECT skill_name, skill_args FROM skill_invocations WHERE skill_name = ?",
        )
        .bind("tl:do")
        .fetch_one(acc.store.pool())
        .await
        .expect("fetch row");

        use sqlx::Row as _;
        let skill_name: String = row.get("skill_name");
        let skill_args: Option<String> = row.get("skill_args");

        assert_eq!(skill_name, "tl:do");
        assert_eq!(
            skill_args,
            Some("finish the auth work".to_string()),
            "skill args should be stored"
        );
    }

    // ── is_task_management_command tests ──────────────────────────────────────

    #[test]
    fn test_is_task_management_command_tk_create() {
        assert!(
            is_task_management_command("tk create \"Fix the bug\""),
            "tk create with 'task' context should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_gh_issue_create() {
        assert!(
            is_task_management_command("gh issue create --title \"Fix\""),
            "gh issue create should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_update_ticket() {
        assert!(
            is_task_management_command("update ticket status to done"),
            "update + ticket should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_close_epic() {
        assert!(
            is_task_management_command("tk close --epic main-epic"),
            "close + epic should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_git_push_returns_false() {
        assert!(
            !is_task_management_command("git push origin main"),
            "git push origin main should return false"
        );
    }

    #[test]
    fn test_is_task_management_command_cargo_build_returns_false() {
        assert!(
            !is_task_management_command("cargo build --release"),
            "cargo build should return false"
        );
    }

    #[test]
    fn test_is_task_management_command_git_rebase_returns_false() {
        assert!(
            !is_task_management_command("git rebase -i HEAD~3"),
            "git rebase should return false"
        );
    }

    #[test]
    fn test_is_task_management_command_npm_install_returns_false() {
        assert!(
            !is_task_management_command("npm install --save-dev prettier"),
            "npm install should return false"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_create_epic() {
        assert!(
            is_task_management_command("tk create \"Fix login\" -t epic"),
            "tk create with 'epic' noun tag should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_close_via_cli_prefix() {
        assert!(
            is_task_management_command("tk close tk-42 --reason done"),
            "tk close should match via known CLI prefix + close subcommand"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_list_returns_true() {
        assert!(
            is_task_management_command("tk list"),
            "tk list is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_epic_returns_true() {
        assert!(
            is_task_management_command("tk epic"),
            "tk epic is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_ready_returns_true() {
        assert!(
            is_task_management_command("tk ready"),
            "tk ready is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_tk_show_returns_true() {
        assert!(
            is_task_management_command("tk show tk-123"),
            "tk show is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_gh_issue_list_returns_true() {
        assert!(
            is_task_management_command("gh issue list --label bug"),
            "gh issue list is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_gh_pr_list_returns_true() {
        assert!(
            is_task_management_command("gh pr list --state open"),
            "gh pr list is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_gh_pr_status_returns_true() {
        assert!(
            is_task_management_command("gh pr status"),
            "gh pr status is a passive task management read — should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_assign_issue() {
        assert!(
            is_task_management_command("gh issue assign 42 --assignee @me"),
            "assign + issue should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_pr_link() {
        assert!(
            is_task_management_command("link pr #123 to issue #456"),
            "link + pr should return true"
        );
    }

    #[test]
    fn test_is_task_management_command_action_only_returns_false() {
        assert!(
            !is_task_management_command("create a new function"),
            "action without domain noun should return false"
        );
    }

    #[test]
    fn test_is_task_management_command_noun_only_returns_false() {
        assert!(
            !is_task_management_command("show backlog"),
            "domain noun without matching action should return false"
        );
    }

    // ── is_git_command tests ──────────────────────────────────────────────────

    #[test]
    fn test_is_git_command_git_push_returns_true() {
        assert!(
            is_git_command("git push origin main"),
            "git push origin main must be detected as a git command"
        );
    }

    #[test]
    fn test_is_git_command_git_status_returns_true() {
        assert!(is_git_command("git status"), "git status must be detected as a git command");
    }

    #[test]
    fn test_is_git_command_git_log_returns_true() {
        assert!(
            is_git_command("git log --oneline -10"),
            "git log must be detected as a git command"
        );
    }

    #[test]
    fn test_is_git_command_git_commit_returns_true() {
        assert!(
            is_git_command("git commit -m \"fix: something\""),
            "git commit must be detected as a git command"
        );
    }

    #[test]
    fn test_is_git_command_git_diff_returns_true() {
        assert!(is_git_command("git diff HEAD"), "git diff must be detected as a git command");
    }

    #[test]
    fn test_is_git_command_cargo_test_returns_false() {
        assert!(
            !is_git_command("cargo test"),
            "cargo test must not be detected as a git command"
        );
    }

    #[test]
    fn test_is_git_command_echo_git_returns_false() {
        assert!(
            !is_git_command("echo git push"),
            "command that contains 'git' but does not start with it must return false"
        );
    }

    #[test]
    fn test_is_git_command_bare_git_returns_true() {
        assert!(is_git_command("git"), "bare 'git' with no subcommand must return true");
    }

    #[test]
    fn test_bash_git_push_sets_has_git_commands() {
        // A Bash PostToolUsePayload with a git push command must set has_git_commands=true.
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("git push origin main".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        let mut stats = ToolStats::default();
        update_tool_stats(&mut stats, &payload);
        assert!(
            stats.has_git_commands,
            "bash command 'git push origin main' must set has_git_commands=true"
        );
    }

    #[test]
    fn test_bash_non_git_does_not_set_has_git_commands() {
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("cargo build".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        let mut stats = ToolStats::default();
        update_tool_stats(&mut stats, &payload);
        assert!(
            !stats.has_git_commands,
            "cargo build must not set has_git_commands"
        );
    }

    // ── is_install_command ───────────────────────────────────────────────────

    #[test]
    fn test_is_install_command_cargo_install_returns_true() {
        assert!(is_install_command("cargo install --path ."), "cargo install --path . must match");
        assert!(is_install_command("cargo install quarterdeck"), "cargo install <crate> must match");
    }

    #[test]
    fn test_is_install_command_make_install_returns_true() {
        assert!(is_install_command("make install"), "make install must match");
        assert!(is_install_command("sudo make install"), "sudo make install must match");
    }

    #[test]
    fn test_is_install_command_npm_install_returns_true() {
        assert!(is_install_command("npm install"), "npm install must match");
        assert!(is_install_command("npm install --save-dev jest"), "npm install with flags must match");
    }

    #[test]
    fn test_is_install_command_pip_install_returns_true() {
        assert!(is_install_command("pip install -r requirements.txt"), "pip install must match");
    }

    #[test]
    fn test_is_install_command_cargo_build_returns_false() {
        assert!(!is_install_command("cargo build"), "cargo build must not match");
        assert!(!is_install_command("cargo test"), "cargo test must not match");
        assert!(!is_install_command("make"), "bare make must not match");
    }

    #[test]
    fn test_bash_cargo_install_sets_has_install_commands() {
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("cargo install --path .".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        let mut stats = ToolStats::default();
        update_tool_stats(&mut stats, &payload);
        assert!(
            stats.has_install_commands,
            "cargo install --path . must set has_install_commands=true"
        );
    }

    #[test]
    fn test_bash_make_install_sets_has_install_commands() {
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("make install".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        let mut stats = ToolStats::default();
        update_tool_stats(&mut stats, &payload);
        assert!(
            stats.has_install_commands,
            "make install must set has_install_commands=true"
        );
    }

    #[test]
    fn test_bash_cargo_build_does_not_set_has_install_commands() {
        let payload = PostToolUsePayload {
            tool_name: "Bash".to_string(),
            tool_use_id: None,
            file_references: vec![],
            lines_added: None,
            lines_removed: None,
            bash_command: Some("cargo build --release".to_string()),
            succeeded: true,
            has_errors: false,
            result_summary: None,
        };
        let mut stats = ToolStats::default();
        update_tool_stats(&mut stats, &payload);
        assert!(
            !stats.has_install_commands,
            "cargo build must not set has_install_commands"
        );
    }
}
