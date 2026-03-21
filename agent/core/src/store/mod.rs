use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{sqlite::SqliteConnectOptions, SqlitePool};
use uuid::Uuid;

use crate::types::{
    BashCommand, Classification, CoreEvent, FileReferenceRow, Session, ToolStats, Turn,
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

/// Summary counts returned by [`Store::stats_overview`].
pub struct StatsOverview {
    pub period_days: i64,
    pub session_count: i64,
    pub turn_count: i64,
    pub classified_count: i64,
    pub unclassified_count: i64,
    pub total_active_seconds: i64,
    pub unique_file_count: i64,
}

/// A single category row returned by [`Store::stats_categories`].
pub struct CategoryStat {
    pub id: String,
    pub label: String,
    pub count: i64,
    pub pct: f64,
}

/// A single active category row returned by [`Store::get_active_categories`].
#[derive(sqlx::FromRow)]
pub struct CategoryRow {
    pub id: String,
    pub label: String,
    pub description: String,
}

/// One row in the classification comparison export.
///
/// Produced by [`Store::export_classification_comparison`]. Carries both the
/// heuristic classification and the human correction (if any) side-by-side so
/// that callers can analyse agreement rates and flag rules that are producing
/// systematic mis-classifications.
pub struct ClassificationExportRow {
    pub turn_id: String,
    pub session_id: String,
    pub turn_ordinal: i64,

    /// Heuristic category slug (always present — every completed turn is classified).
    pub heuristic_category: String,
    pub heuristic_confidence: f64,
    /// SHA256 hash of the classifier config that produced this label.
    pub heuristic_classifier_version: Option<String>,

    /// Human-supplied category, if the turn has been reviewed.
    pub human_category: Option<String>,
    /// Reviewer notes attached to the human classification.
    pub human_notes: Option<String>,

    /// `Some(true)` if the human and heuristic categories agree,
    /// `Some(false)` if they disagree, `None` if not reviewed.
    pub agreement: Option<bool>,

    /// AI-generated category, if one exists (method='ai').
    pub ai_category: Option<String>,
    /// Notes attached to the AI classification.
    pub ai_notes: Option<String>,

    /// `Some(true)` if the AI and heuristic categories agree,
    /// `Some(false)` if they disagree, `None` if no AI classification.
    pub ai_agreement: Option<bool>,

    // Key tool-stat signals used by the heuristic classifier.
    pub write_ratio: f32,
    pub read_ratio: f32,
    pub bash_ratio: f32,
    pub total_tool_calls: u32,

    /// Evidence strings from the heuristic classification, serialised as a
    /// JSON array.  Consumers may parse or treat as an opaque string.
    pub evidence: String,
}

/// Per-version accuracy statistics comparing heuristic labels against ground truth.
#[derive(Debug, Clone, Serialize)]
pub struct VersionAccuracy {
    /// The classifier config version (SHA256 hash), or "unknown" for pre-migration data.
    pub classifier_version: String,
    /// Total turns classified by this version that also have a ground truth label.
    pub total_turns: i64,
    /// Number of turns where heuristic category matches ground truth.
    pub agreement_count: i64,
    /// agreement_count / total_turns as a ratio in [0.0, 1.0].
    pub agreement_rate: f64,
    /// Average heuristic confidence for turns classified by this version.
    pub avg_confidence: f64,
}

/// A single cell in a confusion matrix.
#[derive(Debug, Clone, Serialize)]
pub struct ConfusionEntry {
    /// The heuristic-predicted category.
    pub predicted: String,
    /// The ground truth category (human label, or AI label if no human label).
    pub actual: String,
    /// Number of turns with this (predicted, actual) pair.
    pub count: i64,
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

        // Derive status from ended_at: if we're closing the session, mark it
        // completed; otherwise use the DEFAULT 'active' for new rows.
        let status = if ended_at.is_some() { "completed" } else { "active" };

        // RETURNING gives back the canonical row id regardless of INSERT/UPDATE branch.
        // sqlx infers the RETURNING id as Option<String>; we unwrap since id is NOT NULL.
        let row = sqlx::query!(
            r#"
            INSERT INTO sessions
                (id, source, session_key, started_at, ended_at, branch, cwd,
                 event_count, turn_count, active_seconds, compact_count, tool_stats, status, updated_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_key) DO UPDATE SET
                ended_at       = excluded.ended_at,
                branch         = excluded.branch,
                cwd            = excluded.cwd,
                event_count    = excluded.event_count,
                turn_count     = excluded.turn_count,
                active_seconds = excluded.active_seconds,
                compact_count  = excluded.compact_count,
                tool_stats     = excluded.tool_stats,
                status         = excluded.status,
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
            status,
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
        let row = sqlx::query(
            r#"
            SELECT id, source, session_key,
                   started_at, ended_at, branch, cwd,
                   event_count,
                   (SELECT COUNT(*) FROM turns WHERE turns.session_id = sessions.id) AS turn_count,
                   active_seconds, compact_count,
                   tool_stats, status, created_at, updated_at
            FROM sessions
            WHERE id = ?
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("fetching session")?;

        row.map(|r: sqlx::sqlite::SqliteRow| {
            use sqlx::Row;
            build_session(
                Some(r.try_get("id")?),
                r.try_get("source")?,
                r.try_get("session_key")?,
                r.try_get("started_at")?,
                r.try_get("ended_at")?,
                r.try_get("branch")?,
                r.try_get("cwd")?,
                r.try_get("event_count")?,
                r.try_get("turn_count")?,
                r.try_get("active_seconds")?,
                r.try_get("compact_count")?,
                r.try_get("tool_stats")?,
                r.try_get("status")?,
                r.try_get("created_at")?,
                r.try_get("updated_at")?,
            )
        })
        .transpose()
    }

    /// List sessions ordered by `started_at DESC`.
    pub async fn list_sessions(&self, limit: i64, offset: i64) -> Result<Vec<Session>> {
        let rows = sqlx::query(
            r#"
            SELECT id, source, session_key,
                   started_at, ended_at, branch, cwd,
                   event_count,
                   (SELECT COUNT(*) FROM turns WHERE turns.session_id = sessions.id) AS turn_count,
                   active_seconds, compact_count,
                   tool_stats, status, created_at, updated_at
            FROM sessions
            ORDER BY started_at DESC
            LIMIT ? OFFSET ?
            "#,
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await
        .context("listing sessions")?;

        rows.into_iter()
            .map(|r: sqlx::sqlite::SqliteRow| {
                use sqlx::Row;
                build_session(
                    Some(r.try_get("id")?),
                    r.try_get("source")?,
                    r.try_get("session_key")?,
                    r.try_get("started_at")?,
                    r.try_get("ended_at")?,
                    r.try_get("branch")?,
                    r.try_get("cwd")?,
                    r.try_get("event_count")?,
                    r.try_get("turn_count")?,
                    r.try_get("active_seconds")?,
                    r.try_get("compact_count")?,
                    r.try_get("tool_stats")?,
                    r.try_get("status")?,
                    r.try_get("created_at")?,
                    r.try_get("updated_at")?,
                )
            })
            .collect()
    }

    /// Mark zero-turn open sessions in the same cwd as abandoned.
    ///
    /// Called on each `SessionStart` to clean up stale empty sessions left
    /// behind when Claude Code was started and then resumed without completing
    /// the prior session.
    ///
    /// Only sessions with no turns are abandoned — sessions with real work
    /// remain open. Returns the count of sessions closed.
    pub async fn close_stale_sessions(
        &self,
        cwd: &str,
        current_session_id: &str,
    ) -> Result<i64> {
        let result = sqlx::query!(
            r#"
            UPDATE sessions
            SET ended_at = started_at, active_seconds = 0, status = 'abandoned'
            WHERE cwd = ?
              AND id != ?
              AND ended_at IS NULL
              AND (SELECT COUNT(*) FROM turns WHERE turns.session_id = sessions.id) = 0
            "#,
            cwd,
            current_session_id,
        )
        .execute(&self.pool)
        .await
        .context("closing stale sessions")?;

        Ok(result.rows_affected() as i64)
    }

    // ── Turns ─────────────────────────────────────────────────────────────────

    /// Upsert a turn. Returns the UUID of the canonical row.
    ///
    /// `status` defaults to `"active"` when `None`. Pass `Some("completed")` or
    /// `Some("interrupted")` when closing a turn.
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
        status: Option<&str>,
    ) -> Result<String> {
        let new_id = Uuid::now_v7().to_string();
        let started_at_str = started_at.to_rfc3339();
        let ended_at_str = ended_at.map(|t| t.to_rfc3339());
        let tool_stats_json =
            serde_json::to_string(tool_stats).context("serializing turn tool_stats")?;
        let status_val = status.unwrap_or("active");

        let row = sqlx::query!(
            r#"
            INSERT INTO turns
                (id, session_id, ordinal, started_at, ended_at, duration_ms,
                 event_count, tool_stats, intent_label, status)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(session_id, ordinal) DO UPDATE SET
                ended_at     = excluded.ended_at,
                duration_ms  = excluded.duration_ms,
                event_count  = excluded.event_count,
                tool_stats   = excluded.tool_stats,
                intent_label = excluded.intent_label,
                status       = excluded.status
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
            status_val,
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
                   event_count, tool_stats, intent_label, status, created_at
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
                r.status,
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
                   event_count, tool_stats, intent_label, status, created_at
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
                    r.status,
                    r.created_at,
                )
            })
            .collect()
    }

    /// Fetch turns for a session with optional confidence range, review status,
    /// and sort order filters.
    ///
    /// - `confidence_min` / `confidence_max`: filter by heuristic classification
    ///   confidence (inclusive). When provided a JOIN on classifications is added.
    /// - `reviewed`: `true` = turn has at least one `method = 'human'`
    ///   classification; `false` = no human classification; `None` = all turns.
    /// - `sort_by`: `"confidence"` orders by heuristic confidence ASC;
    ///   any other value (or `None`) orders by `created_at DESC` (default).
    ///
    /// When no filters are supplied the results are identical to
    /// [`get_turns_for_session`] except for the default sort order
    /// (`created_at DESC` instead of `ordinal ASC`).
    pub async fn get_turns_for_session_filtered(
        &self,
        session_id: &str,
        confidence_min: Option<f64>,
        confidence_max: Option<f64>,
        reviewed: Option<bool>,
        sort_by: Option<&str>,
    ) -> Result<Vec<Turn>> {
        // Whether confidence filters are active — requires a JOIN.
        let needs_confidence_join =
            confidence_min.is_some() || confidence_max.is_some() || sort_by == Some("confidence");

        let mut q = String::from(
            r#"
            SELECT t.id, t.session_id, t.ordinal, t.started_at, t.ended_at,
                   t.duration_ms, t.event_count, t.tool_stats, t.intent_label,
                   t.status, t.created_at
            FROM turns t
            "#,
        );

        if needs_confidence_join {
            q.push_str(
                r#"
                LEFT JOIN classifications heur
                  ON heur.turn_id = t.id
                  AND heur.method = 'heuristic'
                "#,
            );
        }

        if reviewed.is_some() {
            q.push_str(
                r#"
                LEFT JOIN classifications human_class
                  ON human_class.turn_id = t.id
                  AND human_class.method = 'human'
                "#,
            );
        }

        let mut conditions: Vec<&str> = vec!["t.session_id = ?"];

        if confidence_min.is_some() {
            conditions.push("heur.confidence >= ?");
        }
        if confidence_max.is_some() {
            conditions.push("heur.confidence <= ?");
        }
        if let Some(rev) = reviewed {
            if rev {
                conditions.push("human_class.id IS NOT NULL");
            } else {
                conditions.push("human_class.id IS NULL");
            }
        }

        q.push_str("WHERE ");
        q.push_str(&conditions.join(" AND "));

        if sort_by == Some("confidence") {
            q.push_str(" ORDER BY heur.confidence ASC");
        } else if sort_by == Some("created_at") {
            q.push_str(" ORDER BY t.created_at DESC");
        } else {
            // Default: match get_turns_for_session's ordering (ordinal ASC).
            q.push_str(" ORDER BY t.ordinal ASC");
        }

        let mut qb = sqlx::query(&q).bind(session_id);

        if let Some(min) = confidence_min {
            qb = qb.bind(min);
        }
        if let Some(max) = confidence_max {
            qb = qb.bind(max);
        }

        let rows = qb
            .fetch_all(&self.pool)
            .await
            .context("fetching filtered turns for session")?;

        rows.into_iter()
            .map(|r: sqlx::sqlite::SqliteRow| {
                use sqlx::Row;
                build_turn(
                    r.try_get("id")?,
                    r.try_get("session_id")?,
                    r.try_get("ordinal")?,
                    r.try_get("started_at")?,
                    r.try_get("ended_at")?,
                    r.try_get("duration_ms")?,
                    r.try_get("event_count")?,
                    r.try_get("tool_stats")?,
                    r.try_get("intent_label")?,
                    r.try_get("status")?,
                    r.try_get("created_at")?,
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
        notes: Option<&str>,
        classifier_version: Option<&str>,
    ) -> Result<()> {
        let id = Uuid::now_v7().to_string();
        let evidence_json =
            serde_json::to_string(evidence).context("serializing evidence")?;

        sqlx::query(
            r#"
            INSERT INTO classifications
                (id, turn_id, category_id, confidence, method,
                 runner_up_category_id, runner_up_confidence, evidence, notes, classifier_version)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(turn_id, method) DO UPDATE SET
                category_id           = excluded.category_id,
                confidence            = excluded.confidence,
                runner_up_category_id = excluded.runner_up_category_id,
                runner_up_confidence  = excluded.runner_up_confidence,
                evidence              = excluded.evidence,
                notes                 = excluded.notes,
                classifier_version    = excluded.classifier_version
            "#,
        )
        .bind(id)
        .bind(turn_id)
        .bind(category_id)
        .bind(confidence)
        .bind(method)
        .bind(runner_up_category_id)
        .bind(runner_up_confidence)
        .bind(evidence_json)
        .bind(notes)
        .bind(classifier_version)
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
        let row = sqlx::query(
            r#"
            SELECT id, turn_id, category_id, confidence, method,
                   runner_up_category_id, runner_up_confidence,
                   evidence, notes, classifier_version, created_at
            FROM classifications
            WHERE turn_id = ?
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(turn_id)
        .fetch_optional(&self.pool)
        .await
        .context("fetching classification for turn")?;

        row.map(|r: sqlx::sqlite::SqliteRow| {
            use sqlx::Row;
            build_classification(
                r.get("id"),
                r.get("turn_id"),
                r.get("category_id"),
                r.get("confidence"),
                r.get("method"),
                r.get("runner_up_category_id"),
                r.get("runner_up_confidence"),
                r.get("evidence"),
                r.get("notes"),
                r.get("classifier_version"),
                r.get("created_at"),
            )
        })
        .transpose()
    }

    /// Fetch a single classification for a turn filtered by method.
    ///
    /// Returns `None` if no classification with the given method exists for
    /// the turn.
    pub async fn get_classification_by_method_for_turn(
        &self,
        turn_id: &str,
        method: &str,
    ) -> Result<Option<Classification>> {
        let row = sqlx::query(
            r#"
            SELECT id, turn_id, category_id, confidence, method,
                   runner_up_category_id, runner_up_confidence,
                   evidence, notes, classifier_version, created_at
            FROM classifications
            WHERE turn_id = ? AND method = ?
            LIMIT 1
            "#,
        )
        .bind(turn_id)
        .bind(method)
        .fetch_optional(&self.pool)
        .await
        .context("fetching classification by method for turn")?;

        row.map(|r: sqlx::sqlite::SqliteRow| {
            use sqlx::Row;
            build_classification(
                r.get("id"),
                r.get("turn_id"),
                r.get("category_id"),
                r.get("confidence"),
                r.get("method"),
                r.get("runner_up_category_id"),
                r.get("runner_up_confidence"),
                r.get("evidence"),
                r.get("notes"),
                r.get("classifier_version"),
                r.get("created_at"),
            )
        })
        .transpose()
    }

    /// Return true if the given category_id exists in the classification_categories table.
    pub async fn is_valid_category(&self, category_id: &str) -> Result<bool> {
        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM classification_categories WHERE id = ?",
            category_id
        )
        .fetch_one(&self.pool)
        .await
        .context("checking category validity")?;

        Ok(count > 0)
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

    // ── Turns (extended queries) ──────────────────────────────────────────────

    /// List turns across all sessions, most-recent first.
    ///
    /// When `session_id` is provided only turns for that session are returned.
    /// When `category` is provided only turns whose most-recent heuristic
    /// classification matches that category slug are returned.
    pub async fn list_turns(
        &self,
        limit: i64,
        offset: i64,
        session_id: Option<&str>,
        category: Option<&str>,
    ) -> Result<Vec<Turn>> {
        // Build the query dynamically: sqlx compile-time macros cannot handle
        // optional WHERE clauses, so we use the runtime query builder here.
        let mut q = String::from(
            r#"
            SELECT t.id, t.session_id, t.ordinal, t.started_at, t.ended_at,
                   t.duration_ms, t.event_count, t.tool_stats, t.intent_label,
                   t.status, t.created_at
            FROM turns t
            "#,
        );

        if category.is_some() {
            q.push_str(
                r#"
                JOIN classifications c
                  ON c.turn_id = t.id
                  AND c.method = 'heuristic'
                "#,
            );
        }

        let mut conditions: Vec<String> = Vec::new();
        if session_id.is_some() {
            conditions.push("t.session_id = ?".to_string());
        }
        if category.is_some() {
            conditions.push("c.category_id = ?".to_string());
        }

        if !conditions.is_empty() {
            q.push_str("WHERE ");
            q.push_str(&conditions.join(" AND "));
        }

        q.push_str(" ORDER BY t.started_at DESC LIMIT ? OFFSET ?");

        let mut qb = sqlx::query(&q);
        if let Some(sid) = session_id {
            qb = qb.bind(sid);
        }
        if let Some(cat) = category {
            qb = qb.bind(cat);
        }
        qb = qb.bind(limit).bind(offset);

        let rows = qb
            .fetch_all(&self.pool)
            .await
            .context("listing turns")?;

        rows.into_iter()
            .map(|r: sqlx::sqlite::SqliteRow| {
                use sqlx::Row;
                build_turn(
                    r.try_get("id")?,
                    r.try_get("session_id")?,
                    r.try_get("ordinal")?,
                    r.try_get("started_at")?,
                    r.try_get("ended_at")?,
                    r.try_get("duration_ms")?,
                    r.try_get("event_count")?,
                    r.try_get("tool_stats")?,
                    r.try_get("intent_label")?,
                    r.try_get("status")?,
                    r.try_get("created_at")?,
                )
            })
            .collect()
    }

    /// Fetch all file references for a single turn.
    pub async fn get_file_references_for_turn(
        &self,
        turn_id: &str,
    ) -> Result<Vec<FileReferenceRow>> {
        let rows = sqlx::query!(
            r#"
            SELECT turn_id, session_id, event_id, path_hash,
                   path_cleartext, tool_name, action, lines_changed
            FROM file_references
            WHERE turn_id = ?
            ORDER BY rowid ASC
            "#,
            turn_id
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching file references for turn")?;

        Ok(rows
            .into_iter()
            .map(|r| FileReferenceRow {
                turn_id: r.turn_id,
                session_id: r.session_id,
                event_id: r.event_id,
                path_hash: r.path_hash,
                path_cleartext: r.path_cleartext,
                tool_name: r.tool_name,
                action: r.action,
                lines_changed: r.lines_changed.map(|v| v as i32),
            })
            .collect())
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

    /// Returns the raw prompt text for a turn, or None if not recorded.
    pub async fn get_raw_prompt_for_turn(&self, turn_id: &str) -> Result<Option<String>> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT prompt_text FROM raw_prompts WHERE turn_id = ? LIMIT 1",
        )
        .bind(turn_id)
        .fetch_optional(&self.pool)
        .await
        .context("fetching raw prompt for turn")?;

        Ok(row)
    }

    // ── Bash commands ─────────────────────────────────────────────────────────

    /// Store a bash command captured from a PostToolUse event.
    pub async fn insert_bash_command(
        &self,
        turn_id: &str,
        session_id: &str,
        event_id: &str,
        command: &str,
        succeeded: bool,
    ) -> Result<()> {
        let id = Uuid::now_v7().to_string();
        let succeeded_int: i64 = if succeeded { 1 } else { 0 };

        sqlx::query!(
            r#"
            INSERT INTO bash_commands (id, turn_id, session_id, event_id, command, succeeded)
            VALUES (?, ?, ?, ?, ?, ?)
            "#,
            id,
            turn_id,
            session_id,
            event_id,
            command,
            succeeded_int,
        )
        .execute(&self.pool)
        .await
        .context("inserting bash command")?;

        Ok(())
    }

    /// Fetch all bash commands for a turn ordered by creation time.
    pub async fn get_bash_commands_for_turn(&self, turn_id: &str) -> Result<Vec<BashCommand>> {
        let rows = sqlx::query!(
            r#"
            SELECT id, turn_id, session_id, event_id, command, succeeded, created_at
            FROM bash_commands
            WHERE turn_id = ?
            ORDER BY created_at ASC
            "#,
            turn_id
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching bash commands for turn")?;

        rows.into_iter()
            .map(|r| {
                let created_at = r
                    .created_at
                    .parse::<DateTime<Utc>>()
                    .context("parsing bash_commands.created_at")?;
                Ok(BashCommand {
                    id: r.id.expect("bash_commands.id is NOT NULL"),
                    turn_id: r.turn_id,
                    session_id: r.session_id,
                    event_id: r.event_id,
                    command: r.command,
                    succeeded: r.succeeded != 0,
                    created_at,
                })
            })
            .collect()
    }

    // ── Skill invocations ─────────────────────────────────────────────────────

    /// Store a skill/slash command invocation captured from a UserPromptSubmit event.
    pub async fn insert_skill_invocation(
        &self,
        turn_id: &str,
        session_id: &str,
        skill_name: &str,
        skill_args: Option<&str>,
        captured_at: DateTime<Utc>,
    ) -> Result<()> {
        let id = Uuid::now_v7().to_string();
        let captured_at_str = captured_at.to_rfc3339();

        sqlx::query!(
            r#"
            INSERT INTO skill_invocations (id, turn_id, session_id, skill_name, skill_args, captured_at)
            VALUES (?, ?, ?, ?, ?, ?)
            "#,
            id,
            turn_id,
            session_id,
            skill_name,
            skill_args,
            captured_at_str,
        )
        .execute(&self.pool)
        .await
        .context("inserting skill invocation")?;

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

    // ── Session total count ───────────────────────────────────────────────────

    /// Return the total number of sessions. Used by the paginated list API.
    pub async fn count_sessions(&self) -> Result<i64> {
        let count = sqlx::query_scalar!("SELECT COUNT(*) FROM sessions")
            .fetch_one(&self.pool)
            .await
            .context("counting sessions")?;
        Ok(count)
    }

    // ── Review counts for a session ───────────────────────────────────────────

    /// Return `(reviewed, total)` turn counts for a session.
    ///
    /// `total` is the number of turns in the session. `reviewed` is the number
    /// of turns that have at least one classification with `method = 'human'`.
    pub async fn review_counts_for_session(
        &self,
        session_id: &str,
    ) -> Result<(i64, i64)> {
        // Use the non-macro query API here because COUNT(*) requires a type
        // annotation that cannot be expressed in the offline sqlx cache format.
        let row: (i64, i64) = sqlx::query_as(
            r#"
            SELECT
                COUNT(DISTINCT c.turn_id) AS reviewed,
                COUNT(*) AS total
            FROM turns t
            LEFT JOIN classifications c ON c.turn_id = t.id AND c.method = 'human'
            WHERE t.session_id = ?
            "#,
        )
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .context("fetching review counts for session")?;

        Ok(row)
    }

    // ── Classification summary for a session ─────────────────────────────────

    /// Return per-category counts for all classified turns in a session.
    ///
    /// Only the most-recent classification per (turn_id, method) pair is
    /// counted — matching the ON CONFLICT behaviour in `upsert_classification`.
    pub async fn classification_counts_for_session(
        &self,
        session_id: &str,
    ) -> Result<std::collections::HashMap<String, i64>> {
        // Use the non-macro query API here because COUNT(*) requires a type
        // annotation that cannot be expressed in the offline sqlx cache format.
        let rows: Vec<(String, i64)> = sqlx::query_as(
            r#"
            SELECT c.category_id, COUNT(*) AS count
            FROM classifications c
            JOIN turns t ON t.id = c.turn_id
            WHERE t.session_id = ?
            GROUP BY c.category_id
            "#,
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .context("fetching classification counts for session")?;

        Ok(rows.into_iter().collect())
    }

    // ── Categories ────────────────────────────────────────────────────────────

    /// Return all active classification categories ordered alphabetically by label.
    ///
    /// Used by the `/api/categories` endpoint to populate classification dropdowns.
    pub async fn get_active_categories(&self) -> Result<Vec<CategoryRow>> {
        let rows = sqlx::query_as::<_, CategoryRow>(
            r#"
            SELECT id, label, description
            FROM classification_categories
            WHERE active = TRUE
            ORDER BY label ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching active categories")?;

        Ok(rows)
    }

    // ── Classification comparison export ─────────────────────────────────────

    /// Export classification comparison data for analysis.
    ///
    /// Returns one [`ClassificationExportRow`] per turn, joining the heuristic
    /// classification and the human correction (if any).  Only turns that have
    /// at least a heuristic classification are returned.
    ///
    /// - `session_id`: when `Some`, only turns belonging to that session are
    ///   returned.
    /// - `reviewed_only`: when `true`, only turns that have a human
    ///   classification are included.
    pub async fn export_classification_comparison(
        &self,
        session_id: Option<&str>,
        reviewed_only: bool,
    ) -> Result<Vec<ClassificationExportRow>> {
        // Build query dynamically — optional filters prevent compile-time macro use.
        let mut q = String::from(
            r#"
            SELECT
                t.id              AS turn_id,
                t.session_id      AS session_id,
                t.ordinal         AS turn_ordinal,
                t.tool_stats      AS tool_stats_json,
                heur.category_id  AS heuristic_category,
                heur.confidence   AS heuristic_confidence,
                heur.evidence          AS heuristic_evidence,
                heur.classifier_version AS heuristic_classifier_version,
                human.category_id AS human_category,
                human.notes       AS human_notes,
                ai.category_id    AS ai_category,
                ai.notes          AS ai_notes
            FROM turns t
            JOIN classifications heur
              ON heur.turn_id = t.id AND heur.method = 'heuristic'
            LEFT JOIN classifications human
              ON human.turn_id = t.id AND human.method = 'human'
            LEFT JOIN classifications ai
              ON ai.turn_id = t.id AND ai.method = 'ai'
            "#,
        );

        let mut conditions: Vec<&str> = Vec::new();
        if session_id.is_some() {
            conditions.push("t.session_id = ?");
        }
        if reviewed_only {
            conditions.push("human.id IS NOT NULL");
        }

        if !conditions.is_empty() {
            q.push_str("WHERE ");
            q.push_str(&conditions.join(" AND "));
        }

        q.push_str(" ORDER BY t.session_id ASC, t.ordinal ASC");

        let mut qb = sqlx::query(&q);
        if let Some(sid) = session_id {
            qb = qb.bind(sid);
        }

        let rows = qb
            .fetch_all(&self.pool)
            .await
            .context("exporting classification comparison")?;

        rows.into_iter()
            .map(|r: sqlx::sqlite::SqliteRow| {
                use sqlx::Row;

                let tool_stats_json: String = r.try_get("tool_stats_json")?;
                let ts: ToolStats = parse_tool_stats(&tool_stats_json)?;

                let heuristic_category: String = r.try_get("heuristic_category")?;
                let heuristic_confidence: f64 = r.try_get("heuristic_confidence")?;
                let evidence_raw: Option<String> = r.try_get("heuristic_evidence")?;
                let evidence = evidence_raw.unwrap_or_else(|| "[]".to_string());
                let heuristic_classifier_version: Option<String> =
                    r.try_get("heuristic_classifier_version")?;

                let human_category: Option<String> = r.try_get("human_category")?;
                let human_notes: Option<String> = r.try_get("human_notes")?;

                let agreement = human_category
                    .as_deref()
                    .map(|hc| hc == heuristic_category.as_str());

                let ai_category: Option<String> = r.try_get("ai_category")?;
                let ai_notes: Option<String> = r.try_get("ai_notes")?;

                let ai_agreement = ai_category
                    .as_deref()
                    .map(|ac| ac == heuristic_category.as_str());

                Ok(ClassificationExportRow {
                    turn_id: r.try_get("turn_id")?,
                    session_id: r.try_get("session_id")?,
                    turn_ordinal: r.try_get("turn_ordinal")?,
                    heuristic_category,
                    heuristic_confidence,
                    heuristic_classifier_version,
                    human_category,
                    human_notes,
                    agreement,
                    ai_category,
                    ai_notes,
                    ai_agreement,
                    write_ratio: ts.write_ratio,
                    read_ratio: ts.read_ratio,
                    bash_ratio: ts.bash_ratio,
                    total_tool_calls: ts.total_tool_calls,
                    evidence,
                })
            })
            .collect()
    }

    // ── Stats overview ────────────────────────────────────────────────────────

    /// Return aggregate counts and totals used by the `/api/stats/overview`
    /// endpoint.
    pub async fn stats_overview(&self, period_days: i64) -> Result<StatsOverview> {
        let cutoff = Utc::now() - chrono::Duration::days(period_days);
        let cutoff_str = cutoff.to_rfc3339();

        let session_count = sqlx::query_scalar!(
            "SELECT COUNT(*) FROM sessions WHERE started_at >= ?",
            cutoff_str
        )
        .fetch_one(&self.pool)
        .await
        .context("counting sessions in period")?;

        let turn_count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) FROM turns t
            JOIN sessions s ON s.id = t.session_id
            WHERE s.started_at >= ?
            "#,
            cutoff_str
        )
        .fetch_one(&self.pool)
        .await
        .context("counting turns in period")?;

        let classified_count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(DISTINCT c.turn_id) FROM classifications c
            JOIN turns t ON t.id = c.turn_id
            JOIN sessions s ON s.id = t.session_id
            WHERE s.started_at >= ? AND c.category_id != 'unclassified'
            "#,
            cutoff_str
        )
        .fetch_one(&self.pool)
        .await
        .context("counting classified turns in period")?;

        let total_active_seconds = sqlx::query_scalar!(
            "SELECT COALESCE(SUM(active_seconds), 0) FROM sessions WHERE started_at >= ?",
            cutoff_str
        )
        .fetch_one(&self.pool)
        .await
        .context("summing active_seconds in period")?;

        let unique_file_count = sqlx::query_scalar!(
            r#"
            SELECT COUNT(DISTINCT fr.path_hash) FROM file_references fr
            JOIN sessions s ON s.id = fr.session_id
            WHERE s.started_at >= ?
            "#,
            cutoff_str
        )
        .fetch_one(&self.pool)
        .await
        .context("counting unique files in period")?;

        Ok(StatsOverview {
            period_days,
            session_count,
            turn_count,
            classified_count,
            unclassified_count: turn_count - classified_count,
            total_active_seconds,
            unique_file_count,
        })
    }

    /// Return per-category counts used by the `/api/stats/categories` endpoint.
    pub async fn stats_categories(&self, period_days: i64) -> Result<Vec<CategoryStat>> {
        let cutoff = Utc::now() - chrono::Duration::days(period_days);
        let cutoff_str = cutoff.to_rfc3339();

        let rows = sqlx::query!(
            r#"
            SELECT c.category_id,
                   cc.label,
                   COUNT(*) AS count
            FROM classifications c
            JOIN classification_categories cc ON cc.id = c.category_id
            JOIN turns t ON t.id = c.turn_id
            JOIN sessions s ON s.id = t.session_id
            WHERE s.started_at >= ?
            GROUP BY c.category_id
            ORDER BY count DESC
            "#,
            cutoff_str
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching category stats")?;

        let total: i64 = rows.iter().map(|r| r.count).sum();

        Ok(rows
            .into_iter()
            .map(|r| {
                let pct = if total > 0 {
                    (r.count as f64 / total as f64 * 100.0 * 10.0).round() / 10.0
                } else {
                    0.0
                };
                CategoryStat {
                    id: r.category_id,
                    label: r.label,
                    count: r.count,
                    pct,
                }
            })
            .collect())
    }

    // ── Turn hydration helpers ────────────────────────────────────────────────

    /// Returns the latest open turn (ended_at IS NULL) for the given session UUID,
    /// or None if no open turn exists.
    ///
    /// Used by [`TurnAccumulator::ensure_session`] to hydrate in-memory state on a
    /// fresh process invocation when a turn is already in progress.
    pub async fn get_open_turn(&self, session_id: &str) -> Result<Option<Turn>> {
        let row = sqlx::query!(
            r#"
            SELECT id, session_id, ordinal, started_at, ended_at, duration_ms,
                   event_count, tool_stats, intent_label, status, created_at
            FROM turns
            WHERE session_id = ? AND ended_at IS NULL
            ORDER BY ordinal DESC
            LIMIT 1
            "#,
            session_id
        )
        .fetch_optional(&self.pool)
        .await
        .context("fetching open turn for session")?;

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
                r.status,
                r.created_at,
            )
        })
        .transpose()
    }

    /// Returns the set of file paths already recorded for a turn.
    ///
    /// Used to populate [`OpenTurn::seen_paths`] when hydrating across process
    /// boundaries, so that `unique_file_count` deduplication continues to work.
    pub async fn get_file_paths_for_turn(
        &self,
        turn_id: &str,
    ) -> Result<std::collections::HashSet<String>> {
        let rows = sqlx::query!(
            r#"
            SELECT DISTINCT path_cleartext
            FROM file_references
            WHERE turn_id = ? AND path_cleartext IS NOT NULL
            "#,
            turn_id
        )
        .fetch_all(&self.pool)
        .await
        .context("fetching file paths for turn")?;

        Ok(rows
            .into_iter()
            .filter_map(|r| r.path_cleartext)
            .collect())
    }

    /// Fetch a single turn by its session ID and ordinal position.
    ///
    /// Returns `None` if no turn with the given session ID and ordinal exists.
    /// Used to retrieve the previous turn for chain context annotations.
    pub async fn get_turn_by_session_and_ordinal(
        &self,
        session_id: &str,
        ordinal: i64,
    ) -> Result<Option<Turn>> {
        let row = sqlx::query!(
            r#"
            SELECT id, session_id, ordinal, started_at, ended_at, duration_ms,
                   event_count, tool_stats, intent_label, status, created_at
            FROM turns
            WHERE session_id = ? AND ordinal = ?
            "#,
            session_id,
            ordinal
        )
        .fetch_optional(&self.pool)
        .await
        .context("fetching turn by session and ordinal")?;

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
                r.status,
                r.created_at,
            )
        })
        .transpose()
    }

    /// Returns the maximum ordinal for all turns in the given session, or None
    /// if no turns exist.
    ///
    /// Used by [`TurnAccumulator::ensure_session`] to set `next_ordinal`
    /// correctly when resuming a session mid-flight.
    pub async fn get_max_turn_ordinal(&self, session_id: &str) -> Result<Option<i64>> {
        let row = sqlx::query_scalar!(
            r#"SELECT MAX(ordinal) AS "max_ordinal: i64" FROM turns WHERE session_id = ?"#,
            session_id
        )
        .fetch_one(&self.pool)
        .await
        .context("fetching max turn ordinal")?;

        Ok(row)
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

    // ── Accuracy metrics ──────────────────────────────────────────────────────

    /// Compute agreement rate between heuristic classifications and ground truth
    /// (human labels preferred, AI labels as fallback), grouped by classifier version.
    ///
    /// Only turns that have both a heuristic classification AND at least one
    /// ground truth label (human or AI) are included.
    pub async fn accuracy_by_version(&self) -> Result<Vec<VersionAccuracy>> {
        let rows = sqlx::query(
            r#"
            SELECT
                COALESCE(heur.classifier_version, 'unknown') AS classifier_version,
                COUNT(*) AS total_turns,
                SUM(CASE
                    WHEN heur.category_id = COALESCE(human.category_id, ai.category_id)
                    THEN 1 ELSE 0
                END) AS agreement_count,
                AVG(heur.confidence) AS avg_confidence
            FROM classifications heur
            LEFT JOIN classifications human
                ON human.turn_id = heur.turn_id AND human.method = 'human'
            LEFT JOIN classifications ai
                ON ai.turn_id = heur.turn_id AND ai.method = 'ai'
            WHERE heur.method = 'heuristic'
                AND (human.id IS NOT NULL OR ai.id IS NOT NULL)
            GROUP BY COALESCE(heur.classifier_version, 'unknown')
            ORDER BY classifier_version ASC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .context("querying accuracy by version")?;

        rows.into_iter()
            .map(|r| {
                use sqlx::Row;
                let total: i64 = r.try_get("total_turns")?;
                let agreed: i64 = r.try_get("agreement_count")?;
                let rate = if total > 0 {
                    agreed as f64 / total as f64
                } else {
                    0.0
                };
                Ok(VersionAccuracy {
                    classifier_version: r.try_get("classifier_version")?,
                    total_turns: total,
                    agreement_count: agreed,
                    agreement_rate: rate,
                    avg_confidence: r.try_get("avg_confidence")?,
                })
            })
            .collect()
    }

    /// Return a confusion matrix for a specific classifier version.
    ///
    /// Each entry represents a (predicted, actual) pair with its count.
    /// Ground truth is the human label if available, otherwise the AI label.
    pub async fn confusion_matrix_by_version(
        &self,
        classifier_version: &str,
    ) -> Result<Vec<ConfusionEntry>> {
        let rows = sqlx::query(
            r#"
            SELECT
                heur.category_id AS predicted,
                COALESCE(human.category_id, ai.category_id) AS actual,
                COUNT(*) AS count
            FROM classifications heur
            LEFT JOIN classifications human
                ON human.turn_id = heur.turn_id AND human.method = 'human'
            LEFT JOIN classifications ai
                ON ai.turn_id = heur.turn_id AND ai.method = 'ai'
            WHERE heur.method = 'heuristic'
                AND COALESCE(heur.classifier_version, 'unknown') = ?
                AND (human.id IS NOT NULL OR ai.id IS NOT NULL)
            GROUP BY heur.category_id, COALESCE(human.category_id, ai.category_id)
            ORDER BY count DESC
            "#,
        )
        .bind(classifier_version)
        .fetch_all(&self.pool)
        .await
        .context("querying confusion matrix by version")?;

        rows.into_iter()
            .map(|r| {
                use sqlx::Row;
                Ok(ConfusionEntry {
                    predicted: r.try_get("predicted")?,
                    actual: r.try_get("actual")?,
                    count: r.try_get("count")?,
                })
            })
            .collect()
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
    status: String,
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
        status,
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
    status: String,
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
        status,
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
    notes: Option<String>,
    classifier_version: Option<String>,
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
        notes,
        classifier_version,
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 2, &ToolStats::default(), None, None)
            .await
            .expect("turn 1");
        store
            .upsert_turn(&session_id, 2, Utc::now(), None, None, 5, &ToolStats::default(), None, None)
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 4, &ToolStats::default(), None, None)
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
                None,
                None,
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None, None)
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
                None,
                None,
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None, None)
            .await
            .expect("turn");

        store
            .upsert_classification(&turn_id, "generation", 0.70, "heuristic", None, None, &[], None, None)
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
                None,
                None,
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None, None)
            .await
            .expect("turn");

        let stats = store.stats().await.expect("stats");
        assert_eq!(stats.total_events, 1);
        assert_eq!(stats.total_sessions, 1);
        assert_eq!(stats.total_turns, 1);
        assert_eq!(stats.classified_turns, 0);
        assert_eq!(stats.unclassified_turns, 1, "one unclassified turn");

        store
            .upsert_classification(&turn_id, "generation", 0.75, "heuristic", None, None, &[], None, None)
            .await
            .expect("classify");

        let stats2 = store.stats().await.expect("stats2");
        assert_eq!(stats2.classified_turns, 1);
        assert_eq!(stats2.unclassified_turns, 0);
    }

    #[tokio::test]
    async fn test_classification_categories_seeded_correctly() {
        let store = make_store().await;

        let count: i64 = sqlx::query_scalar!("SELECT COUNT(*) FROM classification_categories")
            .fetch_one(store.pool())
            .await
            .expect("count");

        assert_eq!(count, 11, "11 categories seeded by migrations 103, 113, and 114");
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
            "discussion",
            "documentation",
            "exploration",
            "generation",
            "iteration",
            "planning",
            "testing",
            "unclassified",
        ];

        assert_eq!(ids, expected, "category slugs must use underscores");
    }

    #[tokio::test]
    async fn test_get_active_categories_returns_all_seeded_categories() {
        let store = make_store().await;

        let categories = store.get_active_categories().await.expect("get active categories");

        assert_eq!(
            categories.len(),
            11,
            "should return all 11 active categories seeded by migrations"
        );
    }

    #[tokio::test]
    async fn test_get_active_categories_ordered_alphabetically_by_label() {
        let store = make_store().await;

        let categories = store.get_active_categories().await.expect("get active categories");

        let labels: Vec<&str> = categories.iter().map(|c| c.label.as_str()).collect();
        let mut sorted = labels.clone();
        sorted.sort_unstable();

        assert_eq!(
            labels, sorted,
            "categories must be ordered alphabetically by label"
        );
    }

    #[tokio::test]
    async fn test_get_active_categories_includes_discussion_and_planning() {
        let store = make_store().await;

        let categories = store.get_active_categories().await.expect("get active categories");

        let ids: Vec<&str> = categories.iter().map(|c| c.id.as_str()).collect();
        assert!(ids.contains(&"discussion"), "discussion category must be present");
        assert!(ids.contains(&"planning"), "planning category must be present");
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 0, &ToolStats::default(), None, None)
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
            .upsert_turn(&session_id, 1, Utc::now(), None, None, 1, &ToolStats::default(), None, None)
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

    #[tokio::test]
    async fn test_accuracy_by_version_empty_returns_empty() {
        let store = make_store().await;
        let result = store.accuracy_by_version().await.unwrap();
        assert!(
            result.is_empty(),
            "fresh store with no classifications should return empty accuracy vec"
        );
    }

    #[tokio::test]
    async fn test_confusion_matrix_by_version_empty_returns_empty() {
        let store = make_store().await;
        let result = store
            .confusion_matrix_by_version("unknown")
            .await
            .unwrap();
        assert!(
            result.is_empty(),
            "fresh store with no classifications should return empty confusion matrix"
        );
    }
}
