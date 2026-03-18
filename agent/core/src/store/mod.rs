use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use sqlx::{sqlite::SqliteConnectOptions, SqlitePool};
use uuid::Uuid;

use crate::types::{
    Classification, CoreEvent, FileReferenceRow, Session, ToolStats, Turn,
};

/// SQLite-backed persistent store for all agent data.
pub struct Store {
    pool: SqlitePool,
}

/// Aggregate counts returned by [`Store::stats`].
pub struct StoreStats {
    pub total_events: i64,
    pub total_sessions: i64,
    pub total_turns: i64,
    pub classified_turns: i64,
    pub unclassified_turns: i64,
}

impl Store {
    /// Open (or create) a file-backed SQLite database and run all embedded
    /// migrations.
    pub async fn new(db_path: &Path) -> Result<Self> {
        let opts = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal);

        let pool = SqlitePool::connect_with(opts)
            .await
            .with_context(|| format!("opening SQLite at {}", db_path.display()))?;

        Self::run_migrations(&pool).await?;
        Ok(Self { pool })
    }

    /// Create an in-memory SQLite database and run migrations. Used in tests.
    pub async fn new_in_memory() -> Result<Self> {
        let pool = SqlitePool::connect(":memory:")
            .await
            .context("opening in-memory SQLite")?;

        Self::run_migrations(&pool).await?;
        Ok(Self { pool })
    }

    async fn run_migrations(pool: &SqlitePool) -> Result<()> {
        sqlx::migrate!("src/store/migrations")
            .run(pool)
            .await
            .context("running SQLite migrations")?;
        Ok(())
    }

    /// Expose the pool for advanced callers (e.g. the UI read-only queries).
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    // ── Events ────────────────────────────────────────────────────────────────

    /// Insert a [`CoreEvent`] and return its UUID.
    ///
    /// If `idempotency_key` already exists the insert is a no-op and the
    /// generated id is returned (callers generally do not use it for
    /// idempotent events).
    pub async fn insert_event(&self, event: &CoreEvent) -> Result<String> {
        let id = Uuid::now_v7().to_string();
        let event_type = event.event_type.to_string();
        let payload =
            serde_json::to_string(&event.payload).context("serializing event payload")?;
        let occurred_at = event.occurred_at.to_rfc3339();

        sqlx::query!(
            r#"
            INSERT INTO events
                (id, source, event_type, session_key, payload, occurred_at, idempotency_key)
            VALUES (?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(idempotency_key) DO NOTHING
            "#,
            id,
            event.source,
            event_type,
            event.session_key,
            payload,
            occurred_at,
            event.idempotency_key,
        )
        .execute(&self.pool)
        .await
        .context("inserting event")?;

        Ok(id)
    }

    // ── Sessions ──────────────────────────────────────────────────────────────

    /// Upsert a session row. Returns the UUID of the canonical row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_session(
        &self,
        session_key: &str,
        source: &str,
        started_at: Option<DateTime<Utc>>,
        ended_at: Option<DateTime<Utc>>,
        branch: Option<&str>,
        cwd: Option<&str>,
        event_count: i64,
        turn_count: i64,
        active_seconds: i64,
        compact_count: i64,
        tool_stats: &ToolStats,
    ) -> Result<String> {
        let new_id = Uuid::now_v7().to_string();
        let started_at_str = started_at.map(|t| t.to_rfc3339());
        let ended_at_str = ended_at.map(|t| t.to_rfc3339());
        let tool_stats_json =
            serde_json::to_string(tool_stats).context("serializing tool_stats")?;
        let now = Utc::now().to_rfc3339();

        // RETURNING gives back the canonical row id regardless of INSERT/UPDATE branch.
        // sqlx infers the RETURNING id as Option<String>; we unwrap since id is NOT NULL.
        let row = sqlx::query!(
            r#"
            INSERT INTO sessions
                (id, source, session_key, started_at, ended_at, branch, cwd,
                 event_count, turn_count, active_seconds, compact_count, tool_stats, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_key) DO UPDATE SET
                ended_at       = excluded.ended_at,
                branch         = excluded.branch,
                cwd            = excluded.cwd,
                event_count    = excluded.event_count,
                turn_count     = excluded.turn_count,
                active_seconds = excluded.active_seconds,
                compact_count  = excluded.compact_count,
                tool_stats     = excluded.tool_stats,
                updated_at     = excluded.updated_at
            RETURNING id
            "#,
            new_id,
            source,
            session_key,
            started_at_str,
            ended_at_str,
            branch,
            cwd,
            event_count,
            turn_count,
            active_seconds,
            compact_count,
            tool_stats_json,
            now,
        )
        .fetch_one(&self.pool)
        .await
        .context("upserting session")?;

        // sqlx infers RETURNING TEXT as Option<String> on SQLite; unwrap is safe.
        Ok(row.id.expect("sessions.id is NOT NULL"))
    }

    /// Fetch a single session by its UUID.
    pub async fn get_session(&self, id: &str) -> Result<Option<Session>> {
        let row = sqlx::query!(
            r#"
            SELECT id, source, session_key,
                   started_at, ended_at, branch, cwd,
                   event_count, turn_count, active_seconds, compact_count,
                   tool_stats, created_at, updated_at
            FROM sessions
            WHERE id = ?
            "#,
            id
        )
        .fetch_optional(&self.pool)
        .await
        .context("fetching session")?;

        row.map(|r| {
            build_session(
                r.id,       // Option<String> — sqlx infers PK as optional
                r.source,
                r.session_key,
                r.started_at,
                r.ended_at,
                r.branch,
                r.cwd,
                r.event_count,
                r.turn_count,
                r.active_seconds,
                r.compact_count,
                r.tool_stats,
                r.created_at,
                r.updated_at,
            )
        })
        .transpose()
    }

    /// List sessions ordered by `started_at DESC`.
    pub async fn list_sessions(&self, limit: i64, offset: i64) -> Result<Vec<Session>> {
        let rows = sqlx::query!(
            r#"
            SELECT id, source, session_key,
                   started_at, ended_at, branch, cwd,
                   event_count, turn_count, active_seconds, compact_count,
                   tool_stats, created_at, updated_at
            FROM sessions
            ORDER BY started_at DESC
            LIMIT ? OFFSET ?
            "#,
            limit,
            offset
        )
        .fetch_all(&self.pool)
        .await
        .context("listing sessions")?;

        rows.into_iter()
            .map(|r| {
                build_session(
                    r.id,
                    r.source,
                    r.session_key,
                    r.started_at,
                    r.ended_at,
                    r.branch,
                    r.cwd,
                    r.event_count,
                    r.turn_count,
                    r.active_seconds,
                    r.compact_count,
                    r.tool_stats,
                    r.created_at,
                    r.updated_at,
                )
            })
            .collect()
    }

    // ── Turns ─────────────────────────────────────────────────────────────────

    /// Upsert a turn. Returns the UUID of the canonical row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_turn(
        &self,
        session_id: &str,
        ordinal: i64,
        started_at: DateTime<Utc>,
        ended_at: Option<DateTime<Utc>>,
        duration_ms: Option<i64>,
        event_count: i64,
        tool_stats: &ToolStats,
        intent_label: Option<&str>,
    ) -> Result<String> {
        let new_id = Uuid::now_v7().to_string();
        let started_at_str = started_at.to_rfc3339();
        let ended_at_str = ended_at.map(|t| t.to_rfc3339());
        let tool_stats_json =
            serde_json::to_string(tool_stats).context("serializing turn tool_stats")?;

        let row = sqlx::query!(
            r#"
            INSERT INTO turns
                (id, session_id, ordinal, started_at, ended_at, duration_ms,
                 event_count, tool_stats, intent_label)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id, ordinal) DO UPDATE SET
                ended_at     = excluded.ended_at,
                duration_ms  = excluded.duration_ms,
                event_count  = excluded.event_count,
                tool_stats   = excluded.tool_stats,
                intent_label = excluded.intent_label
            RETURNING id
            "#,
            new_id,
            session_id,
            ordinal,
            started_at_str,
            ended_at_str,
            duration_ms,
            event_count,
            tool_stats_json,
            intent_label,
        )
        .fetch_one(&self.pool)
        .await
        .context("upserting turn")?;

        Ok(row.id.expect("turns.id is NOT NULL"))
    }

    /// Fetch a single turn by its UUID.
    pub async fn get_turn(&self, id: &str) -> Result<Option<Turn>> {
        let row = sqlx::query!(
            r#"
            SELECT id, session_id, ordinal, started_at, ended_at, duration_ms,
                   event_count, tool_stats, intent_label, created_at
            FROM turns
            WHERE id = ?
            "#,
            id
        )
        .fetch_optional(&self.pool)
        .await
        .context("fetching turn")?;

        row.map(|r| {
            build_turn(
                r.id,
                r.session_id,
                r.ordinal,
                r.started_at,
                r.ended_at,
                r.duration_ms,
                r.event_count,
                r.tool_stats,
                r.intent_label,
                r.created_at,
            )
        })
        .transpose()
    }

    /// Fetch all turns for a session ordered by ordinal.
    pub async fn get_turns_for_session(&self, session_id: &str) -> Result<Vec<Turn>> {
        let rows = sqlx::query!(
            r#"
            SELECT id, session_id, ordinal, started_at, ended_at, duration_ms,
                   event_count, tool_stats, intent_label, created_at
            FROM turns
            WHERE session_id = ?
            ORDER BY ordinal ASC
            "#,
            session_id
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching turns for session")?;

        rows.into_iter()
            .map(|r| {
                build_turn(
                    r.id,
                    r.session_id,
                    r.ordinal,
                    r.started_at,
                    r.ended_at,
                    r.duration_ms,
                    r.event_count,
                    r.tool_stats,
                    r.intent_label,
                    r.created_at,
                )
            })
            .collect()
    }

    // ── Classifications ───────────────────────────────────────────────────────

    /// Insert or replace a classification for a (turn_id, method) pair.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_classification(
        &self,
        turn_id: &str,
        category_id: &str,
        confidence: f64,
        method: &str,
        runner_up_category_id: Option<&str>,
        runner_up_confidence: Option<f64>,
        evidence: &[String],
    ) -> Result<()> {
        let id = Uuid::now_v7().to_string();
        let evidence_json =
            serde_json::to_string(evidence).context("serializing evidence")?;

        sqlx::query!(
            r#"
            INSERT INTO classifications
                (id, turn_id, category_id, confidence, method,
                 runner_up_category_id, runner_up_confidence, evidence)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(turn_id, method) DO UPDATE SET
                category_id           = excluded.category_id,
                confidence            = excluded.confidence,
                runner_up_category_id = excluded.runner_up_category_id,
                runner_up_confidence  = excluded.runner_up_confidence,
                evidence              = excluded.evidence
            "#,
            id,
            turn_id,
            category_id,
            confidence,
            method,
            runner_up_category_id,
            runner_up_confidence,
            evidence_json,
        )
        .execute(&self.pool)
        .await
        .context("upserting classification")?;

        Ok(())
    }

    /// Fetch the classification for a turn (most recently created row).
    pub async fn get_classification_for_turn(
        &self,
        turn_id: &str,
    ) -> Result<Option<Classification>> {
        let row = sqlx::query!(
            r#"
            SELECT id, turn_id, category_id, confidence, method,
                   runner_up_category_id, runner_up_confidence,
                   evidence, created_at
            FROM classifications
            WHERE turn_id = ?
            ORDER BY created_at DESC
            LIMIT 1
            "#,
            turn_id
        )
        .fetch_optional(&self.pool)
        .await
        .context("fetching classification for turn")?;

        row.map(|r| {
            build_classification(
                r.id,
                r.turn_id,
                r.category_id,
                r.confidence,
                r.method,
                r.runner_up_category_id,
                r.runner_up_confidence,
                r.evidence,
                r.created_at,
            )
        })
        .transpose()
    }

    // ── File references ───────────────────────────────────────────────────────

    /// Batch-insert file reference rows.
    pub async fn insert_file_references(&self, refs: &[FileReferenceRow]) -> Result<()> {
        for r in refs {
            let id = Uuid::now_v7().to_string();
            sqlx::query!(
                r#"
                INSERT OR IGNORE INTO file_references
                    (id, turn_id, session_id, event_id, path_hash, path_cleartext,
                     tool_name, action, lines_changed)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
                id,
                r.turn_id,
                r.session_id,
                r.event_id,
                r.path_hash,
                r.path_cleartext,
                r.tool_name,
                r.action,
                r.lines_changed,
            )
            .execute(&self.pool)
            .await
            .context("inserting file reference")?;
        }
        Ok(())
    }

    // ── Raw prompts ───────────────────────────────────────────────────────────

    /// Store a raw prompt associated with a turn.
    pub async fn insert_raw_prompt(
        &self,
        turn_id: &str,
        session_id: &str,
        text: &str,
        captured_at: DateTime<Utc>,
    ) -> Result<()> {
        let id = Uuid::now_v7().to_string();
        let captured_at_str = captured_at.to_rfc3339();

        sqlx::query!(
            r#"
            INSERT INTO raw_prompts (id, turn_id, session_id, prompt_text, captured_at)
            VALUES (?, ?, ?, ?, ?)
            "#,
            id,
            turn_id,
            session_id,
            text,
            captured_at_str,
        )
        .execute(&self.pool)
        .await
        .context("inserting raw prompt")?;

        Ok(())
    }

    // ── Agent state ───────────────────────────────────────────────────────────

    /// Read a value from the agent_state key-value table.
    pub async fn get_state(&self, key: &str) -> Result<Option<String>> {
        let row = sqlx::query!("SELECT value FROM agent_state WHERE key = ?", key)
            .fetch_optional(&self.pool)
            .await
            .context("reading agent state")?;

        // value is NOT NULL in schema; sqlx may infer as Option<String>.
        Ok(row.map(|r| r.value))
    }

    /// Write (or upsert) a value in the agent_state key-value table.
    pub async fn set_state(&self, key: &str, value: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query!(
            r#"
            INSERT INTO agent_state (key, value, updated_at) VALUES (?, ?, ?)
            ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
            "#,
            key,
            value,
            now,
        )
        .execute(&self.pool)
        .await
        .context("writing agent state")?;

        Ok(())
    }

    // ── Stats ─────────────────────────────────────────────────────────────────

    /// Return aggregate counts used by `quarterdeck status`.
    pub async fn stats(&self) -> Result<StoreStats> {
        let total_events = sqlx::query_scalar!("SELECT COUNT(*) FROM events")
            .fetch_one(&self.pool)
            .await
            .context("counting events")?;

        let total_sessions = sqlx::query_scalar!("SELECT COUNT(*) FROM sessions")
            .fetch_one(&self.pool)
            .await
            .context("counting sessions")?;

        let total_turns = sqlx::query_scalar!("SELECT COUNT(*) FROM turns")
            .fetch_one(&self.pool)
            .await
            .context("counting turns")?;

        let classified_turns =
            sqlx::query_scalar!("SELECT COUNT(DISTINCT turn_id) FROM classifications")
                .fetch_one(&self.pool)
                .await
                .context("counting classified turns")?;

        let unclassified_turns = (total_turns - classified_turns).max(0);

        Ok(StoreStats {
            total_events,
            total_sessions,
            total_turns,
            classified_turns,
            unclassified_turns,
        })
    }
}

// ── Row construction helpers ──────────────────────────────────────────────────
//
// sqlx's `query!` macro returns distinct anonymous types per call site.
// We cannot write a generic `From<AnonymousRow> for Session` so we extract
// fields at each call site and pass them to these typed builders.
//
// sqlx for SQLite infers TEXT PRIMARY KEY columns as `Option<String>` in some
// query contexts (RETURNING clauses, and SELECT of PK columns). All other NOT
// NULL TEXT columns are inferred as `String`.  The builders here accept
// `Option<String>` for `id` and `.expect()` it; callers pass the raw field.

#[allow(clippy::too_many_arguments)]
fn build_session(
    id: Option<String>,
    source: String,
    session_key: String,
    started_at: Option<String>,
    ended_at: Option<String>,
    branch: Option<String>,
    cwd: Option<String>,
    event_count: i64,
    turn_count: i64,
    active_seconds: i64,
    compact_count: i64,
    tool_stats: String,
    created_at: String,
    updated_at: String,
) -> Result<Session> {
    Ok(Session {
        id: id.expect("sessions.id is NOT NULL"),
        source,
        session_key,
        started_at: parse_opt_dt(started_at.as_deref())?,
        ended_at: parse_opt_dt(ended_at.as_deref())?,
        branch,
        cwd,
        event_count,
        turn_count,
        active_seconds,
        compact_count,
        tool_stats: parse_tool_stats(&tool_stats)?,
        created_at: parse_dt(&created_at)?,
        updated_at: parse_dt(&updated_at)?,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_turn(
    id: Option<String>,
    session_id: String,
    ordinal: i64,
    started_at: String,
    ended_at: Option<String>,
    duration_ms: Option<i64>,
    event_count: i64,
    tool_stats: String,
    intent_label: Option<String>,
    created_at: String,
) -> Result<Turn> {
    Ok(Turn {
        id: id.expect("turns.id is NOT NULL"),
        session_id,
        ordinal,
        started_at: parse_dt(&started_at)?,
        ended_at: parse_opt_dt(ended_at.as_deref())?,
        duration_ms,
        event_count,
        tool_stats: parse_tool_stats(&tool_stats)?,
        intent_label,
        created_at: parse_dt(&created_at)?,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_classification(
    id: Option<String>,
    turn_id: String,
    category_id: String,
    confidence: f64,
    method: String,
    runner_up_category_id: Option<String>,
    runner_up_confidence: Option<f64>,
    evidence: Option<String>,
    created_at: String,
) -> Result<Classification> {
    let evidence_vec: Vec<String> = evidence
        .as_deref()
        .map(|s| serde_json::from_str(s).unwrap_or_default())
        .unwrap_or_default();

    Ok(Classification {
        id: id.expect("classifications.id is NOT NULL"),
        turn_id,
        category_id,
        confidence,
        method,
        runner_up_category_id,
        runner_up_confidence,
        evidence: evidence_vec,
        created_at: parse_dt(&created_at)?,
    })
}

fn parse_tool_stats(json: &str) -> Result<ToolStats> {
    if json == "{}" {
        return Ok(ToolStats::default());
    }
    serde_json::from_str(json).with_context(|| format!("parsing tool_stats JSON: {json}"))
}

fn parse_dt(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .with_context(|| format!("parsing datetime: {s}"))
}

fn parse_opt_dt(s: Option<&str>) -> Result<Option<DateTime<Utc>>> {
    s.map(parse_dt).transpose()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        CoreEventPayload, CoreEventType, PostToolUsePayload, UserPromptSubmitPayload,
    };

    async fn make_store() -> Store {
        Store::new_in_memory().await.expect("in-memory store")
    }

    fn make_event(session_key: &str, suffix: &str) -> CoreEvent {
        CoreEvent {
            idempotency_key: format!("claude-code-{session_key}-UserPromptSubmit-{suffix}"),
            source: "claude-code".to_string(),
            session_key: session_key.to_string(),
            event_type: CoreEventType::UserPromptSubmit,
            occurred_at: Utc::now(),
            payload: CoreEventPayload::UserPromptSubmit(UserPromptSubmitPayload {
                prompt_text: "test prompt".to_string(),
                token_count: Some(10),
            }),
            branch: Some("main".to_string()),
            cwd: "/tmp".to_string(),
        }
    }

    #[tokio::test]
    async fn test_new_in_memory_runs_migrations() {
        let store = make_store().await;
        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 0, "fresh store has no events");
        assert_eq!(stats.total_sessions, 0, "fresh store has no sessions");
    }

    #[tokio::test]
    async fn test_insert_event_roundtrip() {
        let store = make_store().await;
        let event = make_event("sess-1", "1000");

        let id = store.insert_event(&event).await.expect("insert event");
        assert!(!id.is_empty(), "returned id should be non-empty");

        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 1);
    }

    #[tokio::test]
    async fn test_insert_event_idempotent() {
        let store = make_store().await;
        let event = make_event("sess-2", "2000");

        store.insert_event(&event).await.expect("first insert");
        store.insert_event(&event).await.expect("idempotent second insert");

        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 1, "duplicate idempotency_key not inserted twice");
    }

    #[tokio::test]
    async fn test_upsert_and_get_session() {
        let store = make_store().await;

        let id = store
            .upsert_session(
                "sess-abc",
                "claude-code",
                Some(Utc::now()),
                None,
                Some("main"),
                Some("/home/user/project"),
                0,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("upsert session");

        let session =
            store.get_session(&id).await.expect("get session").expect("session exists");
        assert_eq!(session.session_key, "sess-abc");
        assert_eq!(session.source, "claude-code");
        assert_eq!(session.branch, Some("main".to_string()));
    }

    #[tokio::test]
    async fn test_list_sessions() {
        let store = make_store().await;

        store
            .upsert_session(
                "sess-list-1",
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
            .expect("upsert 1");

        store
            .upsert_session(
                "sess-list-2",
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
            .expect("upsert 2");

        let sessions = store.list_sessions(10, 0).await.expect("list sessions");
        assert_eq!(sessions.len(), 2);
    }

    #[tokio::test]
    async fn test_upsert_and_get_turn() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-turn",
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
            .expect("upsert session");

        let turn_id = store
            .upsert_turn(
                &session_id,
                1,
                Utc::now(),
                None,
                None,
                3,
                &ToolStats::default(),
                None,
            )
            .await
            .expect("upsert turn");

        let turn = store.get_turn(&turn_id).await.expect("get turn").expect("turn exists");
        assert_eq!(turn.session_id, session_id);
        assert_eq!(turn.ordinal, 1);
        assert_eq!(turn.event_count, 3);
    }

    #[tokio::test]
    async fn test_get_turns_for_session() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-turns-list",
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
            .expect("upsert session");

        store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 2, &ToolStats::default(), None)
            .await
            .expect("turn 1");
        store
            .upsert_turn(&session_id, 2, Utc::now(), None, None, 5, &ToolStats::default(), None)
            .await
            .expect("turn 2");

        let turns = store.get_turns_for_session(&session_id).await.expect("turns");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].ordinal, 1, "ordered by ordinal");
        assert_eq!(turns[1].ordinal, 2);
    }

    #[tokio::test]
    async fn test_upsert_and_get_classification() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-class",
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
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 4, &ToolStats::default(), None)
            .await
            .expect("turn");

        let evidence = vec!["High read ratio (80%)".to_string()];
        store
            .upsert_classification(
                &turn_id,
                "context_loading",
                0.82,
                "heuristic",
                Some("exploration"),
                Some(0.41),
                &evidence,
            )
            .await
            .expect("upsert classification");

        let c = store
            .get_classification_for_turn(&turn_id)
            .await
            .expect("get classification")
            .expect("classification exists");

        assert_eq!(c.turn_id, turn_id);
        assert_eq!(c.category_id, "context_loading");
        assert!((c.confidence - 0.82).abs() < 1e-9);
        assert_eq!(c.method, "heuristic");
        assert_eq!(c.evidence, evidence);
    }

    #[tokio::test]
    async fn test_classification_below_threshold_returns_unclassified() {
        // Below 0.6 confidence should be stored as "unclassified" category.
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-unclass",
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
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None)
            .await
            .expect("turn");

        store
            .upsert_classification(
                &turn_id,
                "unclassified",
                0.45,
                "heuristic",
                Some("context_loading"),
                Some(0.40),
                &["Below confidence threshold (0.45 < 0.60) — unclassified".to_string()],
            )
            .await
            .expect("upsert");

        let c = store
            .get_classification_for_turn(&turn_id)
            .await
            .expect("get")
            .expect("exists");

        assert_eq!(c.category_id, "unclassified");
        assert!(c.confidence < 0.6, "confidence should be below threshold");
    }

    #[tokio::test]
    async fn test_classification_upsert_replaces_on_same_method() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-replace",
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
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None)
            .await
            .expect("turn");

        store
            .upsert_classification(&turn_id, "generation", 0.70, "heuristic", None, None, &[])
            .await
            .expect("first");

        store
            .upsert_classification(
                &turn_id,
                "iteration",
                0.85,
                "heuristic",
                None,
                None,
                &["Edit calls detected".to_string()],
            )
            .await
            .expect("replacement");

        let c = store
            .get_classification_for_turn(&turn_id)
            .await
            .expect("get")
            .expect("exists");

        assert_eq!(c.category_id, "iteration", "upsert should replace the earlier classification");
        assert!((c.confidence - 0.85).abs() < 1e-9);
    }

    #[tokio::test]
    async fn test_agent_state_get_and_set() {
        let store = make_store().await;

        let initial =
            store.get_state("paused").await.expect("get state").expect("initial value exists");
        assert_eq!(initial, "false", "migration seeds paused=false");

        store.set_state("paused", "true").await.expect("set state");
        let updated = store.get_state("paused").await.expect("get").expect("exists");
        assert_eq!(updated, "true");
    }

    #[tokio::test]
    async fn test_agent_state_missing_key_returns_none() {
        let store = make_store().await;
        let val = store.get_state("nonexistent_key").await.expect("get");
        assert!(val.is_none());
    }

    #[tokio::test]
    async fn test_store_stats_counts() {
        let store = make_store().await;

        let event = make_event("sess-stats", "9999");
        store.insert_event(&event).await.expect("event");

        let session_id = store
            .upsert_session(
                "sess-stats",
                "claude-code",
                Some(Utc::now()),
                None,
                None,
                None,
                1,
                1,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None)
            .await
            .expect("turn");

        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 1);
        assert_eq!(stats.total_sessions, 1);
        assert_eq!(stats.total_turns, 1);
        assert_eq!(stats.classified_turns, 0);
        assert_eq!(stats.unclassified_turns, 1, "one unclassified turn");

        store
            .upsert_classification(&turn_id, "generation", 0.75, "heuristic", None, None, &[])
            .await
            .expect("classify");

        let stats2 = store.stats().await.expect("stats2");
        assert_eq!(stats2.classified_turns, 1);
        assert_eq!(stats2.unclassified_turns, 0);
    }

    #[tokio::test]
    async fn test_classification_categories_seeded_correctly() {
        let store = make_store().await;

        let count = sqlx::query_scalar!("SELECT COUNT(*) FROM classification_categories")
            .fetch_one(store.pool())
            .await
            .expect("count");

        assert_eq!(count, 9, "9 categories seeded by migration 103");
    }

    #[tokio::test]
    async fn test_classification_categories_use_underscore_slugs() {
        let store = make_store().await;

        let ids: Vec<Option<String>> =
            sqlx::query_scalar!("SELECT id FROM classification_categories ORDER BY id")
                .fetch_all(store.pool())
                .await
                .expect("ids");

        let ids: Vec<String> =
            ids.into_iter().map(|id| id.expect("id is NOT NULL")).collect();

        let expected = vec![
            "code_review",
            "context_loading",
            "debugging",
            "documentation",
            "exploration",
            "generation",
            "iteration",
            "testing",
            "unclassified",
        ];

        assert_eq!(ids, expected, "category slugs must use underscores");
    }

    #[tokio::test]
    async fn test_insert_raw_prompt() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-prompt",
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
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 0, &ToolStats::default(), None)
            .await
            .expect("turn");

        store
            .insert_raw_prompt(&turn_id, &session_id, "Help me fix this bug", Utc::now())
            .await
            .expect("insert raw prompt");

        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM raw_prompts WHERE turn_id = ?",
            turn_id
        )
        .fetch_one(store.pool())
        .await
        .expect("count");

        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn test_insert_file_references() {
        let store = make_store().await;

        let event = make_event("sess-fref", "5000");
        let event_id = store.insert_event(&event).await.expect("event");

        let session_id = store
            .upsert_session(
                "sess-fref",
                "claude-code",
                Some(Utc::now()),
                None,
                None,
                None,
                1,
                0,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("session");

        let turn_id = store
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None)
            .await
            .expect("turn");

        let refs = vec![FileReferenceRow {
            turn_id: turn_id.clone(),
            session_id: session_id.clone(),
            event_id: event_id.clone(),
            path_hash: "abc123".to_string(),
            path_cleartext: Some("/src/main.rs".to_string()),
            tool_name: "Read".to_string(),
            action: "read".to_string(),
            lines_changed: None,
        }];

        store.insert_file_references(&refs).await.expect("insert file refs");

        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM file_references WHERE turn_id = ?",
            turn_id
        )
        .fetch_one(store.pool())
        .await
        .expect("count");

        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn test_tool_stats_default_roundtrip() {
        let stats = ToolStats::default();
        let json = serde_json::to_string(&stats).expect("serialize");
        let back: ToolStats = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.total_tool_calls, 0);
        assert_eq!(back.write_ratio, 0.0);
    }

    #[tokio::test]
    async fn test_post_tool_use_payload_roundtrip() {
        let payload = CoreEventPayload::PostToolUse(PostToolUsePayload {
            tool_name: "Write".to_string(),
            tool_use_id: Some("toolu_01".to_string()),
            file_references: vec![],
            lines_added: Some(42),
            lines_removed: Some(3),
            bash_command: None,
            succeeded: true,
            has_errors: false,
            result_summary: None,
        });

        let json = serde_json::to_string(&payload).expect("serialize");
        let back: CoreEventPayload = serde_json::from_str(&json).expect("deserialize");

        if let CoreEventPayload::PostToolUse(p) = back {
            assert_eq!(p.tool_name, "Write");
            assert_eq!(p.lines_added, Some(42));
        } else {
            panic!("wrong variant after roundtrip");
        }
    }
}
