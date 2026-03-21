//! Local web UI — Axum router with read-only JSON API endpoints.
//!
//! All routes are unauthenticated (local-only, Phase 1). The SPA fallback
//! serves embedded static assets from `src/assets/`, falling back to
//! `index.html` for unknown paths so the SPA can handle client-side routing.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use include_dir::{Dir, include_dir};
use serde::{Deserialize, Serialize};

use quarterdeck_core::store::Store;

#[allow(dead_code)] // used only in release builds via #[cfg(not(debug_assertions))]
static ASSETS: Dir = include_dir!("$CARGO_MANIFEST_DIR/src/assets");

// ── Shared state ──────────────────────────────────────────────────────────────

pub struct AppState {
    pub store: Store,
}

// ── Router ────────────────────────────────────────────────────────────────────

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/sessions", get(handlers::list_sessions))
        .route("/api/sessions/{id}", get(handlers::get_session))
        .route("/api/sessions/{id}/turns", get(handlers::list_turns))
        .route("/api/turns/{id}", get(handlers::get_turn))
        .route("/api/turns/{id}/file-references", get(handlers::list_file_references))
        .route("/api/turns/{id}/classification", post(handlers::set_human_classification))
        .route("/api/stats/overview", get(handlers::stats_overview))
        .route("/api/stats/categories", get(handlers::stats_categories))
        .route("/api/categories", get(handlers::categories))
        .fallback(serve_asset)
        .with_state(state)
}

// ── Server entry point ────────────────────────────────────────────────────────

/// Start the UI server and block until a Ctrl-C signal is received.
///
/// This is the public entry point used by the `quarterdeck ui` CLI command.
/// Callers do not need to depend on `axum` directly.
pub async fn serve(store: quarterdeck_core::store::Store, port: u16) -> anyhow::Result<()> {
    use std::net::SocketAddr;

    let state = Arc::new(AppState { store });
    let app = router(state);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;

    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
            println!("\nShutting down...");
        })
        .await?;

    Ok(())
}

// ── Static asset fallback ─────────────────────────────────────────────────────

/// Debug build: read assets from disk on every request so HTML/CSS/JS edits
/// are visible immediately after a browser refresh without recompiling.
#[cfg(debug_assertions)]
async fn serve_asset(uri: axum::http::Uri) -> impl IntoResponse {
    use axum::http::header;

    let raw_path = uri.path().trim_start_matches('/');

    // Reject path traversal attempts.
    if raw_path.contains("..") {
        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "text/plain".to_owned())], b"bad request".to_vec()).into_response();
    }

    let asset_path = if raw_path.is_empty() { "index.html" } else { raw_path };

    let assets_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/assets");
    let full_path = std::path::Path::new(assets_dir).join(asset_path);

    match tokio::fs::read(&full_path).await {
        Ok(bytes) => {
            let mime = mime_guess::from_path(asset_path).first_or_octet_stream();
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime.as_ref().to_owned()),
                    (header::CACHE_CONTROL, "no-cache".to_owned()),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => {
            // SPA routing: fall back to index.html for unknown paths.
            let index_path = std::path::Path::new(assets_dir).join("index.html");
            match tokio::fs::read(&index_path).await {
                Ok(bytes) => (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
                        (header::CACHE_CONTROL, "no-cache".to_owned()),
                    ],
                    bytes,
                )
                    .into_response(),
                Err(_) => (
                    StatusCode::NOT_FOUND,
                    [(header::CONTENT_TYPE, "text/plain".to_owned())],
                    b"index.html not found".to_vec(),
                )
                    .into_response(),
            }
        }
    }
}

/// Release build: serve assets from the compile-time-embedded copy.
#[cfg(not(debug_assertions))]
async fn serve_asset(uri: axum::http::Uri) -> impl IntoResponse {
    let raw_path = uri.path().trim_start_matches('/');
    let path = if raw_path.is_empty() { "index.html" } else { raw_path };

    match ASSETS.get_file(path) {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, mime.as_ref().to_owned())],
                file.contents().to_vec(),
            )
                .into_response()
        }
        None => {
            // SPA routing: serve index.html for all unknown paths.
            let index = ASSETS
                .get_file("index.html")
                .expect("index.html must be present in assets");
            (
                StatusCode::OK,
                [(
                    axum::http::header::CONTENT_TYPE,
                    "text/html; charset=utf-8".to_owned(),
                )],
                index.contents().to_vec(),
            )
                .into_response()
        }
    }
}

// ── Error type ────────────────────────────────────────────────────────────────

pub(crate) struct ApiError(anyhow::Error);

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({ "error": self.0.to_string() });
        (StatusCode::INTERNAL_SERVER_ERROR, axum::Json(body)).into_response()
    }
}

// ── Query param types ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct PaginationParams {
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    20
}

#[derive(Debug, Deserialize)]
pub struct PeriodParams {
    #[serde(default = "default_period_days")]
    pub days: i64,
}

fn default_period_days() -> i64 {
    7
}

/// Query parameters for `GET /api/sessions/:id/turns`.
///
/// All parameters are optional; omitting them preserves the default behaviour
/// (all turns for the session, ordered by ordinal ascending).
#[derive(Debug, Deserialize)]
pub struct TurnFilterParams {
    /// Minimum heuristic confidence (inclusive). Turns without a heuristic
    /// classification are excluded when this is set.
    pub confidence_min: Option<f64>,
    /// Maximum heuristic confidence (inclusive). Turns without a heuristic
    /// classification are excluded when this is set.
    pub confidence_max: Option<f64>,
    /// Filter by review status. `true` = has a `method='human'` classification;
    /// `false` = no human classification; omit = all turns.
    pub reviewed: Option<bool>,
    /// Sort order. `"confidence"` = heuristic confidence ASC;
    /// `"created_at"` = created_at DESC; omit = ordinal ASC (default).
    pub sort_by: Option<String>,
}

// ── Response shapes ───────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct ClassificationSummary {
    pub dominant_category: Option<String>,
    pub categories: std::collections::HashMap<String, i64>,
}

#[derive(Debug, Serialize)]
pub struct ReviewStats {
    pub reviewed: i64,
    pub total: i64,
}

#[derive(Debug, Serialize)]
pub struct SessionResponse {
    pub id: String,
    pub session_key: String,
    pub source: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub branch: Option<String>,
    pub cwd: Option<String>,
    pub event_count: i64,
    pub turn_count: i64,
    pub active_seconds: i64,
    pub status: String,
    pub classification_summary: ClassificationSummary,
    pub review_stats: ReviewStats,
}

#[derive(Debug, Serialize)]
pub struct TurnResponse {
    pub id: String,
    pub session_id: String,
    pub ordinal: i64,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub event_count: i64,
    pub tool_stats: quarterdeck_core::types::ToolStats,
    pub status: String,
    pub classification: Option<ClassificationResponse>,
    pub human_classification: Option<ClassificationResponse>,
    pub ai_classification: Option<ClassificationResponse>,
    pub prompt_text: Option<String>,
    pub bash_commands: Vec<BashCommandResponse>,
}

#[derive(Debug, Serialize)]
pub struct BashCommandResponse {
    pub command: String,
    pub succeeded: bool,
}

#[derive(Debug, Serialize)]
pub struct ClassificationResponse {
    pub category_id: String,
    pub confidence: f64,
    pub method: String,
    pub runner_up_category_id: Option<String>,
    pub runner_up_confidence: Option<f64>,
    pub evidence: Vec<String>,
    pub notes: Option<String>,
    pub classifier_version: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct HumanClassificationRequest {
    pub category_id: String,
    pub notes: Option<String>,
    /// Classification method. Must be `"human"` or `"ai"`. Defaults to `"human"` if omitted.
    pub method: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ClassificationPairResponse {
    pub heuristic: Option<ClassificationResponse>,
    pub human: Option<ClassificationResponse>,
    pub ai: Option<ClassificationResponse>,
}

#[derive(Debug, Serialize)]
pub struct FileReferenceResponse {
    pub turn_id: String,
    pub session_id: String,
    pub path_hash: String,
    pub path_cleartext: Option<String>,
    pub tool_name: String,
    pub action: String,
    pub lines_changed: Option<i32>,
}

#[derive(Debug, Serialize)]
pub struct CategoryStatResponse {
    pub id: String,
    pub label: String,
    pub count: i64,
    pub pct: f64,
}

#[derive(Debug, Serialize)]
pub struct CategoryResponse {
    pub id: String,
    pub label: String,
    pub description: String,
}

// ── Handlers ──────────────────────────────────────────────────────────────────

pub(crate) mod handlers {
    use super::*;
    use axum::Json;
    use quarterdeck_core::store::{CategoryStat, StatsOverview};

    // ── GET /api/sessions ──────────────────────────────────────────────────────

    pub async fn list_sessions(
        State(state): State<Arc<AppState>>,
        Query(params): Query<PaginationParams>,
    ) -> Result<impl IntoResponse, ApiError> {
        let sessions = state
            .store
            .list_sessions(params.limit, params.offset)
            .await?;

        let total = state.store.count_sessions().await?;

        let mut session_responses: Vec<SessionResponse> = Vec::with_capacity(sessions.len());
        for session in sessions {
            let counts = state
                .store
                .classification_counts_for_session(&session.id)
                .await?;
            let dominant_category = dominant_category_from_counts(&counts);
            let (reviewed, review_total) = state
                .store
                .review_counts_for_session(&session.id)
                .await?;
            session_responses.push(SessionResponse {
                id: session.id,
                session_key: session.session_key,
                source: session.source,
                started_at: session.started_at.map(|dt| dt.to_rfc3339()),
                ended_at: session.ended_at.map(|dt| dt.to_rfc3339()),
                branch: session.branch,
                cwd: session.cwd,
                event_count: session.event_count,
                turn_count: session.turn_count,
                active_seconds: session.active_seconds,
                status: session.status,
                classification_summary: ClassificationSummary {
                    dominant_category,
                    categories: counts,
                },
                review_stats: ReviewStats {
                    reviewed,
                    total: review_total,
                },
            });
        }

        let body = serde_json::json!({
            "sessions": session_responses,
            "total": total,
            "page": (params.offset / params.limit.max(1)) + 1,
            "page_size": params.limit,
        });
        Ok(axum::Json(body))
    }

    // ── GET /api/sessions/:id ──────────────────────────────────────────────────

    pub async fn get_session(
        State(state): State<Arc<AppState>>,
        Path(id): Path<String>,
    ) -> Result<impl IntoResponse, ApiError> {
        let session = state.store.get_session(&id).await?;
        let Some(session) = session else {
            let body = serde_json::json!({ "error": "session not found" });
            return Ok((StatusCode::NOT_FOUND, axum::Json(body)).into_response());
        };

        let counts = state
            .store
            .classification_counts_for_session(&session.id)
            .await?;
        let dominant_category = dominant_category_from_counts(&counts);
        let (reviewed, review_total) = state
            .store
            .review_counts_for_session(&session.id)
            .await?;

        let response = SessionResponse {
            id: session.id,
            session_key: session.session_key,
            source: session.source,
            started_at: session.started_at.map(|dt| dt.to_rfc3339()),
            ended_at: session.ended_at.map(|dt| dt.to_rfc3339()),
            branch: session.branch,
            cwd: session.cwd,
            event_count: session.event_count,
            turn_count: session.turn_count,
            active_seconds: session.active_seconds,
            status: session.status,
            classification_summary: ClassificationSummary {
                dominant_category,
                categories: counts,
            },
            review_stats: ReviewStats {
                reviewed,
                total: review_total,
            },
        };

        Ok(axum::Json(serde_json::json!({ "session": response })).into_response())
    }

    // ── GET /api/sessions/:id/turns ────────────────────────────────────────────

    pub async fn list_turns(
        State(state): State<Arc<AppState>>,
        Path(id): Path<String>,
        Query(filters): Query<TurnFilterParams>,
    ) -> Result<impl IntoResponse, ApiError> {
        // Verify session exists first.
        let session = state.store.get_session(&id).await?;
        if session.is_none() {
            let body = serde_json::json!({ "error": "session not found" });
            return Ok((StatusCode::NOT_FOUND, axum::Json(body)).into_response());
        }

        let turns = state
            .store
            .get_turns_for_session_filtered(
                &id,
                filters.confidence_min,
                filters.confidence_max,
                filters.reviewed,
                filters.sort_by.as_deref(),
            )
            .await?;

        let mut turn_responses: Vec<TurnResponse> = Vec::with_capacity(turns.len());
        for turn in turns {
            let classification = state
                .store
                .get_classification_by_method_for_turn(&turn.id, "heuristic")
                .await?
                .map(classification_to_response);

            let human_classification = state
                .store
                .get_classification_by_method_for_turn(&turn.id, "human")
                .await?
                .map(classification_to_response);

            let ai_classification = state
                .store
                .get_classification_by_method_for_turn(&turn.id, "ai")
                .await?
                .map(classification_to_response);

            turn_responses.push(TurnResponse {
                id: turn.id,
                session_id: turn.session_id,
                ordinal: turn.ordinal,
                started_at: turn.started_at.to_rfc3339(),
                ended_at: turn.ended_at.map(|dt| dt.to_rfc3339()),
                duration_ms: turn.duration_ms,
                event_count: turn.event_count,
                tool_stats: turn.tool_stats,
                status: turn.status,
                classification,
                human_classification,
                ai_classification,
                prompt_text: None,
                bash_commands: Vec::new(),
            });
        }

        Ok(axum::Json(serde_json::json!({ "turns": turn_responses })).into_response())
    }

    // ── GET /api/turns/:id ─────────────────────────────────────────────────────

    pub async fn get_turn(
        State(state): State<Arc<AppState>>,
        Path(id): Path<String>,
    ) -> Result<impl IntoResponse, ApiError> {
        let turn = state.store.get_turn(&id).await?;
        let Some(turn) = turn else {
            let body = serde_json::json!({ "error": "turn not found" });
            return Ok((StatusCode::NOT_FOUND, axum::Json(body)).into_response());
        };

        let classification = state
            .store
            .get_classification_by_method_for_turn(&turn.id, "heuristic")
            .await?
            .map(classification_to_response);

        let human_classification = state
            .store
            .get_classification_by_method_for_turn(&turn.id, "human")
            .await?
            .map(classification_to_response);

        let ai_classification = state
            .store
            .get_classification_by_method_for_turn(&turn.id, "ai")
            .await?
            .map(classification_to_response);

        let prompt_text = state
            .store
            .get_raw_prompt_for_turn(&turn.id)
            .await
            .ok()
            .flatten();

        let bash_commands = state
            .store
            .get_bash_commands_for_turn(&turn.id)
            .await?
            .into_iter()
            .map(|c| BashCommandResponse { command: c.command, succeeded: c.succeeded })
            .collect();

        let response = TurnResponse {
            id: turn.id,
            session_id: turn.session_id,
            ordinal: turn.ordinal,
            started_at: turn.started_at.to_rfc3339(),
            ended_at: turn.ended_at.map(|dt| dt.to_rfc3339()),
            duration_ms: turn.duration_ms,
            event_count: turn.event_count,
            tool_stats: turn.tool_stats,
            status: turn.status,
            classification,
            human_classification,
            ai_classification,
            prompt_text,
            bash_commands,
        };

        Ok(axum::Json(serde_json::json!({ "turn": response })).into_response())
    }

    // ── GET /api/turns/:id/file-references ────────────────────────────────────

    pub async fn list_file_references(
        State(state): State<Arc<AppState>>,
        Path(id): Path<String>,
    ) -> Result<impl IntoResponse, ApiError> {
        // Verify turn exists first.
        let turn = state.store.get_turn(&id).await?;
        if turn.is_none() {
            let body = serde_json::json!({ "error": "turn not found" });
            return Ok((StatusCode::NOT_FOUND, axum::Json(body)).into_response());
        }

        let refs = state.store.get_file_references_for_turn(&id).await?;

        let file_refs: Vec<FileReferenceResponse> = refs
            .into_iter()
            .map(|r| FileReferenceResponse {
                turn_id: r.turn_id,
                session_id: r.session_id,
                path_hash: r.path_hash,
                path_cleartext: r.path_cleartext,
                tool_name: r.tool_name,
                action: r.action,
                lines_changed: r.lines_changed,
            })
            .collect();

        Ok(axum::Json(serde_json::json!({ "file_references": file_refs })).into_response())
    }

    // ── GET /api/stats/overview ────────────────────────────────────────────────

    pub async fn stats_overview(
        State(state): State<Arc<AppState>>,
        Query(params): Query<PeriodParams>,
    ) -> Result<impl IntoResponse, ApiError> {
        let overview: StatsOverview = state.store.stats_overview(params.days).await?;

        let body = serde_json::json!({
            "period_days": overview.period_days,
            "session_count": overview.session_count,
            "turn_count": overview.turn_count,
            "classified_count": overview.classified_count,
            "unclassified_count": overview.unclassified_count,
            "total_active_seconds": overview.total_active_seconds,
            "unique_file_count": overview.unique_file_count,
        });
        Ok(axum::Json(body))
    }

    // ── GET /api/stats/categories ─────────────────────────────────────────────

    pub async fn stats_categories(
        State(state): State<Arc<AppState>>,
        Query(params): Query<PeriodParams>,
    ) -> Result<impl IntoResponse, ApiError> {
        let categories: Vec<CategoryStat> = state.store.stats_categories(params.days).await?;

        let cat_responses: Vec<CategoryStatResponse> = categories
            .into_iter()
            .map(|c| CategoryStatResponse {
                id: c.id,
                label: c.label,
                count: c.count,
                pct: c.pct,
            })
            .collect();

        let body = serde_json::json!({
            "period_days": params.days,
            "categories": cat_responses,
        });
        Ok(axum::Json(body))
    }

    // ── GET /api/categories ───────────────────────────────────────────────────

    pub async fn categories(
        State(state): State<Arc<AppState>>,
    ) -> Result<impl IntoResponse, ApiError> {
        let categories = state.store.get_active_categories().await?;

        let cat_responses: Vec<CategoryResponse> = categories
            .into_iter()
            .map(|c| CategoryResponse {
                id: c.id,
                label: c.label,
                description: c.description,
            })
            .collect();

        Ok(axum::Json(cat_responses))
    }

    // ── Private helpers ───────────────────────────────────────────────────────

    fn classification_to_response(
        c: quarterdeck_core::types::Classification,
    ) -> ClassificationResponse {
        ClassificationResponse {
            category_id: c.category_id,
            confidence: c.confidence,
            method: c.method,
            runner_up_category_id: c.runner_up_category_id,
            runner_up_confidence: c.runner_up_confidence,
            evidence: c.evidence,
            notes: c.notes,
            classifier_version: c.classifier_version.as_ref().map(|v| {
                if v.len() >= 12 {
                    v[..12].to_string()
                } else {
                    v.clone()
                }
            }),
        }
    }

    // ── POST /api/turns/:id/classification ────────────────────────────────────

    pub async fn set_human_classification(
        State(state): State<Arc<AppState>>,
        Path(turn_id): Path<String>,
        Json(req): Json<HumanClassificationRequest>,
    ) -> Result<impl IntoResponse, ApiError> {
        // Verify turn exists.
        let turn = state.store.get_turn(&turn_id).await?;
        if turn.is_none() {
            let body = serde_json::json!({ "error": "turn not found" });
            return Ok((StatusCode::NOT_FOUND, axum::Json(body)).into_response());
        }

        // Validate and resolve method — defaults to "human" when omitted.
        let method = match req.method.as_deref().unwrap_or("human") {
            "human" => "human",
            "ai" => "ai",
            other => {
                let body = serde_json::json!({
                    "error": format!("invalid method {:?} — expected 'human' or 'ai'", other)
                });
                return Ok((StatusCode::BAD_REQUEST, axum::Json(body)).into_response());
            }
        };

        // Verify category_id is valid.
        let valid = state.store.is_valid_category(&req.category_id).await?;
        if !valid {
            let body = serde_json::json!({ "error": "unknown category_id" });
            return Ok((StatusCode::BAD_REQUEST, axum::Json(body)).into_response());
        }

        // Store classification with confidence 1.0 (reviewer is certain).
        state
            .store
            .upsert_classification(
                &turn_id,
                &req.category_id,
                1.0,
                method,
                None,
                None,
                &[],
                req.notes.as_deref(),
                None,
            )
            .await?;

        // Return heuristic, human, and ai classifications.
        let heuristic = state
            .store
            .get_classification_by_method_for_turn(&turn_id, "heuristic")
            .await?
            .map(classification_to_response);

        let human = state
            .store
            .get_classification_by_method_for_turn(&turn_id, "human")
            .await?
            .map(classification_to_response);

        let ai = state
            .store
            .get_classification_by_method_for_turn(&turn_id, "ai")
            .await?
            .map(classification_to_response);

        let pair = ClassificationPairResponse { heuristic, human, ai };
        Ok(axum::Json(serde_json::json!({ "classification": pair })).into_response())
    }
}

fn dominant_category_from_counts(
    counts: &std::collections::HashMap<String, i64>,
) -> Option<String> {
    counts
        .iter()
        .filter(|(k, _)| k.as_str() != "unclassified")
        .max_by_key(|(_, &v)| v)
        .map(|(k, _)| k.clone())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use axum_test::TestServer;
    use quarterdeck_core::{store::Store, types::ToolStats};

    async fn make_test_server() -> TestServer {
        let store = Store::new_in_memory().await.expect("in-memory store");
        let state = Arc::new(AppState { store });
        let app = router(state);
        TestServer::new(app)
    }

    async fn make_store() -> Store {
        Store::new_in_memory().await.expect("in-memory store")
    }

    // ── GET /api/sessions ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_list_sessions_returns_empty_array_on_empty_store() {
        let server = make_test_server().await;

        let response = server.get("/api/sessions").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        assert_eq!(json["sessions"].as_array().unwrap().len(), 0);
        assert_eq!(json["total"].as_i64().unwrap(), 0);
    }

    #[tokio::test]
    async fn test_list_sessions_returns_sessions_after_insert() {
        let store = make_store().await;

        store
            .upsert_session(
                "sess-ui-1",
                "claude-code",
                Some(chrono::Utc::now()),
                None,
                Some("main"),
                Some("/home/user/project"),
                3,
                1,
                120,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("upsert");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get("/api/sessions").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let sessions = json["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1, "should return one session");
        assert_eq!(sessions[0]["source"].as_str().unwrap(), "claude-code");
        assert_eq!(sessions[0]["branch"].as_str().unwrap(), "main");
        assert_eq!(json["total"].as_i64().unwrap(), 1);
    }

    // ── GET /api/sessions/:id ──────────────────────────────────────────────────

    #[tokio::test]
    async fn test_get_session_returns_404_for_unknown_id() {
        let server = make_test_server().await;

        let response =
            server.get("/api/sessions/00000000-0000-0000-0000-000000000000").await;

        response.assert_status(StatusCode::NOT_FOUND);
        let json = response.json::<serde_json::Value>();
        assert!(json["error"].as_str().unwrap().contains("not found"));
    }

    #[tokio::test]
    async fn test_get_session_returns_session_by_id() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-ui-get",
                "claude-code",
                Some(chrono::Utc::now()),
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
            .expect("upsert");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/sessions/{session_id}")).await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        assert_eq!(json["session"]["id"].as_str().unwrap(), session_id);
    }

    // ── GET /api/sessions/:id/turns ────────────────────────────────────────────

    #[tokio::test]
    async fn test_list_turns_returns_turns_for_session() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-turns-ui",
                "claude-code",
                Some(chrono::Utc::now()),
                None,
                None,
                None,
                0,
                2,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("upsert session");

        store
            .upsert_turn(
                &session_id,
                1,
                chrono::Utc::now(),
                None,
                None,
                3,
                &ToolStats::default(),
                None,
                None,
            )
            .await
            .expect("turn 1");
        store
            .upsert_turn(
                &session_id,
                2,
                chrono::Utc::now(),
                None,
                None,
                5,
                &ToolStats::default(),
                None,
                None,
            )
            .await
            .expect("turn 2");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/sessions/{session_id}/turns")).await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let turns = json["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 2, "both turns should be returned");
        assert_eq!(turns[0]["ordinal"].as_i64().unwrap(), 1);
        assert_eq!(turns[1]["ordinal"].as_i64().unwrap(), 2);
    }

    // ── GET /api/sessions/:id/turns — filter params ───────────────────────────

    async fn make_session_with_classified_turns_for_ui(store: &Store) -> (String, String) {
        let session_id = store
            .upsert_session(
                "sess-filter-ui", "claude-code",
                Some(chrono::Utc::now()), None, None, None,
                0, 3, 0, 0, &ToolStats::default(),
            )
            .await
            .expect("session");
        let t1 = store
            .upsert_turn(&session_id, 1, chrono::Utc::now(), None, None, 1, &ToolStats::default(), None, None)
            .await.expect("t1");
        let t2 = store
            .upsert_turn(&session_id, 2, chrono::Utc::now(), None, None, 1, &ToolStats::default(), None, None)
            .await.expect("t2");
        let t3 = store
            .upsert_turn(&session_id, 3, chrono::Utc::now(), None, None, 1, &ToolStats::default(), None, None)
            .await.expect("t3");
        store.upsert_classification(&t1, "generation", 0.90, "heuristic", None, None, &[], None, None).await.expect("c t1");
        store.upsert_classification(&t2, "unclassified", 0.50, "heuristic", None, None, &[], None, None).await.expect("c t2");
        store.upsert_classification(&t3, "iteration", 0.75, "heuristic", None, None, &[], None, None).await.expect("c t3 h");
        store.upsert_classification(&t3, "iteration", 1.0, "human", None, None, &[], None, None).await.expect("c t3 human");
        (session_id, t3)
    }

    #[tokio::test]
    async fn test_list_turns_confidence_min_filters_low_confidence_turns() {
        let store = make_store().await;
        let (session_id, _) = make_session_with_classified_turns_for_ui(&store).await;
        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));
        let response = server.get(&format!("/api/sessions/{session_id}/turns?confidence_min=0.6")).await;
        response.assert_status_ok();
        let turns = response.json::<serde_json::Value>()["turns"].as_array().unwrap().clone();
        assert_eq!(turns.len(), 2, "confidence_min=0.6 should exclude the 0.50 turn");
        for t in &turns {
            assert_ne!(t["ordinal"].as_i64().unwrap(), 2, "ordinal 2 (0.50) must be excluded");
        }
    }

    #[tokio::test]
    async fn test_list_turns_confidence_max_filters_high_confidence_turns() {
        let store = make_store().await;
        let (session_id, _) = make_session_with_classified_turns_for_ui(&store).await;
        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));
        let response = server.get(&format!("/api/sessions/{session_id}/turns?confidence_max=0.80")).await;
        response.assert_status_ok();
        let turns = response.json::<serde_json::Value>()["turns"].as_array().unwrap().clone();
        assert_eq!(turns.len(), 2, "confidence_max=0.80 should exclude the 0.90 turn");
        for t in &turns {
            assert_ne!(t["ordinal"].as_i64().unwrap(), 1, "ordinal 1 (0.90) must be excluded");
        }
    }

    #[tokio::test]
    async fn test_list_turns_reviewed_true_returns_only_human_classified() {
        let store = make_store().await;
        let (session_id, t3_id) = make_session_with_classified_turns_for_ui(&store).await;
        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));
        let response = server.get(&format!("/api/sessions/{session_id}/turns?reviewed=true")).await;
        response.assert_status_ok();
        let turns = response.json::<serde_json::Value>()["turns"].as_array().unwrap().clone();
        assert_eq!(turns.len(), 1, "reviewed=true should return only the 1 reviewed turn");
        assert_eq!(turns[0]["id"].as_str().unwrap(), t3_id);
    }

    #[tokio::test]
    async fn test_list_turns_reviewed_false_returns_unreviewed_turns() {
        let store = make_store().await;
        let (session_id, _) = make_session_with_classified_turns_for_ui(&store).await;
        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));
        let response = server.get(&format!("/api/sessions/{session_id}/turns?reviewed=false")).await;
        response.assert_status_ok();
        let turns = response.json::<serde_json::Value>()["turns"].as_array().unwrap().clone();
        assert_eq!(turns.len(), 2, "reviewed=false should exclude the reviewed turn");
        for t in &turns {
            assert_ne!(t["ordinal"].as_i64().unwrap(), 3, "ordinal 3 (reviewed) must be excluded");
        }
    }

    #[tokio::test]
    async fn test_list_turns_sort_by_confidence_orders_ascending() {
        let store = make_store().await;
        let (session_id, _) = make_session_with_classified_turns_for_ui(&store).await;
        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));
        let response = server.get(&format!("/api/sessions/{session_id}/turns?sort_by=confidence")).await;
        response.assert_status_ok();
        let turns = response.json::<serde_json::Value>()["turns"].as_array().unwrap().clone();
        let ordinals: Vec<i64> = turns.iter().map(|t| t["ordinal"].as_i64().unwrap()).collect();
        // Ascending confidence: t2(0.50), t3(0.75), t1(0.90)
        assert_eq!(ordinals, vec![2, 3, 1], "turns must be sorted by confidence ASC");
    }

    // ── GET /api/stats/overview ────────────────────────────────────────────────

    #[tokio::test]
    async fn test_stats_overview_returns_correct_counts() {
        let store = make_store().await;

        let session_id = store
            .upsert_session(
                "sess-stats-ui",
                "claude-code",
                Some(chrono::Utc::now()),
                None,
                None,
                None,
                2,
                1,
                300,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("session");

        let turn_id = store
            .upsert_turn(
                &session_id,
                1,
                chrono::Utc::now(),
                None,
                None,
                2,
                &ToolStats::default(),
                None,
                None,
            )
            .await
            .expect("turn");

        store
            .upsert_classification(
                &turn_id,
                "generation",
                0.80,
                "heuristic",
                None,
                None,
                &[],
                None,
                None,
            )
            .await
            .expect("classify");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get("/api/stats/overview").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        assert_eq!(json["session_count"].as_i64().unwrap(), 1);
        assert_eq!(json["turn_count"].as_i64().unwrap(), 1);
        assert_eq!(json["classified_count"].as_i64().unwrap(), 1);
        assert_eq!(json["unclassified_count"].as_i64().unwrap(), 0);
        assert_eq!(json["total_active_seconds"].as_i64().unwrap(), 300);
    }

    // ── GET /api/categories ────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_get_categories_returns_all_active_categories() {
        let server = make_test_server().await;

        let response = server.get("/api/categories").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let categories = json.as_array().expect("response is a JSON array");
        assert_eq!(
            categories.len(),
            11,
            "should return all 11 active categories"
        );
    }

    #[tokio::test]
    async fn test_get_categories_ordered_alphabetically_by_label() {
        let server = make_test_server().await;

        let response = server.get("/api/categories").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let categories = json.as_array().expect("response is a JSON array");
        let labels: Vec<&str> = categories
            .iter()
            .map(|c| c["label"].as_str().expect("label is a string"))
            .collect();
        let mut sorted = labels.clone();
        sorted.sort_unstable();
        assert_eq!(labels, sorted, "categories must be in alphabetical order by label");
    }

    #[tokio::test]
    async fn test_get_categories_response_has_id_label_description_fields() {
        let server = make_test_server().await;

        let response = server.get("/api/categories").await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let categories = json.as_array().expect("response is a JSON array");
        let first = &categories[0];
        assert!(first.get("id").is_some(), "each category must have an id field");
        assert!(first.get("label").is_some(), "each category must have a label field");
        assert!(
            first.get("description").is_some(),
            "each category must have a description field"
        );
    }

    // ── Pagination ─────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_list_sessions_pagination_limit_and_offset() {
        let store = make_store().await;

        for i in 0..5u32 {
            store
                .upsert_session(
                    &format!("sess-page-{i}"),
                    "claude-code",
                    Some(chrono::Utc::now()),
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
                .expect("upsert");
        }

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        // First page: 2 items
        let r1 = server.get("/api/sessions?limit=2&offset=0").await;
        r1.assert_status_ok();
        let j1 = r1.json::<serde_json::Value>();
        assert_eq!(
            j1["sessions"].as_array().unwrap().len(),
            2,
            "limit=2 should return 2"
        );
        assert_eq!(j1["total"].as_i64().unwrap(), 5, "total should be all 5");

        // Second page: next 2 items
        let r2 = server.get("/api/sessions?limit=2&offset=2").await;
        r2.assert_status_ok();
        let j2 = r2.json::<serde_json::Value>();
        assert_eq!(
            j2["sessions"].as_array().unwrap().len(),
            2,
            "offset=2 should return next 2"
        );

        // Third page: 1 remaining
        let r3 = server.get("/api/sessions?limit=2&offset=4").await;
        r3.assert_status_ok();
        let j3 = r3.json::<serde_json::Value>();
        assert_eq!(
            j3["sessions"].as_array().unwrap().len(),
            1,
            "offset=4 with 5 total should return 1"
        );
    }

    // ── POST /api/turns/:id/classification ─────────────────────────────────

    async fn make_session_with_turn(store: &Store) -> (String, String) {
        let session_id = store
            .upsert_session(
                "sess-human-class",
                "claude-code",
                Some(chrono::Utc::now()),
                None,
                None,
                None,
                0,
                1,
                0,
                0,
                &ToolStats::default(),
            )
            .await
            .expect("session");

        let turn_id = store
            .upsert_turn(
                &session_id, 1, chrono::Utc::now(), None, None, 3,
                &ToolStats::default(), None, None,
            )
            .await
            .expect("turn");

        // Seed a heuristic classification.
        store
            .upsert_classification(&turn_id, "generation", 0.80, "heuristic", None, None, &[], None, None)
            .await
            .expect("heuristic classification");

        (session_id, turn_id)
    }

    #[tokio::test]
    async fn test_post_human_classification_stores_human_method_row() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "iteration" }))
            .await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let human = &json["classification"]["human"];
        assert_eq!(human["method"].as_str().unwrap(), "human");
        assert_eq!(human["category_id"].as_str().unwrap(), "iteration");
        assert!((human["confidence"].as_f64().unwrap() - 1.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn test_post_human_classification_with_notes_persists_and_returns_notes() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({
                "category_id": "debugging",
                "notes": "Reviewer confirmed: this is a debugging turn"
            }))
            .await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let human = &json["classification"]["human"];
        assert_eq!(
            human["notes"].as_str().unwrap(),
            "Reviewer confirmed: this is a debugging turn"
        );
    }

    #[tokio::test]
    async fn test_post_human_classification_does_not_modify_heuristic_classification() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        // Submit human classification.
        server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "debugging" }))
            .await
            .assert_status_ok();

        // Fetch the pair via GET turn detail.
        let get_response = server.get(&format!("/api/turns/{turn_id}")).await;
        get_response.assert_status_ok();
        let json = get_response.json::<serde_json::Value>();

        let heuristic = &json["turn"]["classification"];
        assert_eq!(
            heuristic["category_id"].as_str().unwrap(),
            "generation",
            "heuristic classification must not be modified"
        );
        assert_eq!(
            heuristic["method"].as_str().unwrap(),
            "heuristic"
        );
    }

    #[tokio::test]
    async fn test_post_human_classification_with_invalid_category_id_returns_400() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "nonexistent_category_xyz" }))
            .await;

        response.assert_status(StatusCode::BAD_REQUEST);
        let json = response.json::<serde_json::Value>();
        assert!(json["error"].as_str().unwrap().contains("category_id"));
    }

    #[tokio::test]
    async fn test_post_human_classification_with_unknown_turn_id_returns_404() {
        let server = make_test_server().await;

        let response = server
            .post("/api/turns/00000000-0000-0000-0000-000000000000/classification")
            .json(&serde_json::json!({ "category_id": "iteration" }))
            .await;

        response.assert_status(StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_get_turn_detail_includes_human_classification_when_present() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        // Add a human classification directly.
        store
            .upsert_classification(
                &turn_id,
                "debugging",
                1.0,
                "human",
                None,
                None,
                &[],
                Some("Confirmed by reviewer"),
                None,
            )
            .await
            .expect("human classification");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/turns/{turn_id}")).await;
        response.assert_status_ok();

        let json = response.json::<serde_json::Value>();
        let turn = &json["turn"];

        // Heuristic classification should still be present.
        assert_eq!(turn["classification"]["category_id"].as_str().unwrap(), "generation");

        // Human classification should be included.
        let human = &turn["human_classification"];
        assert_eq!(human["category_id"].as_str().unwrap(), "debugging");
        assert_eq!(human["method"].as_str().unwrap(), "human");
        assert_eq!(human["notes"].as_str().unwrap(), "Confirmed by reviewer");
    }

    #[tokio::test]
    async fn test_get_turn_detail_human_classification_is_null_when_not_present() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/turns/{turn_id}")).await;
        response.assert_status_ok();

        let json = response.json::<serde_json::Value>();
        assert!(
            json["turn"]["human_classification"].is_null(),
            "human_classification should be null when not reviewed"
        );
    }

    // ── method='ai' on POST /api/turns/:id/classification ─────────────────

    #[tokio::test]
    async fn test_post_classification_with_method_ai_stores_ai_method_row() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "debugging", "method": "ai" }))
            .await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let ai = &json["classification"]["ai"];
        assert_eq!(ai["method"].as_str().unwrap(), "ai");
        assert_eq!(ai["category_id"].as_str().unwrap(), "debugging");
        assert!((ai["confidence"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        // human should remain null
        assert!(json["classification"]["human"].is_null());
    }

    #[tokio::test]
    async fn test_post_classification_with_explicit_method_human_stores_human_row() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "iteration", "method": "human" }))
            .await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let human = &json["classification"]["human"];
        assert_eq!(human["method"].as_str().unwrap(), "human");
        assert_eq!(human["category_id"].as_str().unwrap(), "iteration");
        // ai should remain null
        assert!(json["classification"]["ai"].is_null());
    }

    #[tokio::test]
    async fn test_post_classification_with_no_method_defaults_to_human() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "exploration" }))
            .await;

        response.assert_status_ok();
        let json = response.json::<serde_json::Value>();
        let human = &json["classification"]["human"];
        assert_eq!(
            human["method"].as_str().unwrap(),
            "human",
            "omitting method should default to 'human'"
        );
        assert_eq!(human["category_id"].as_str().unwrap(), "exploration");
    }

    #[tokio::test]
    async fn test_post_classification_with_invalid_method_returns_400() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server
            .post(&format!("/api/turns/{turn_id}/classification"))
            .json(&serde_json::json!({ "category_id": "generation", "method": "robot" }))
            .await;

        response.assert_status(StatusCode::BAD_REQUEST);
        let json = response.json::<serde_json::Value>();
        assert!(
            json["error"].as_str().unwrap().contains("invalid method"),
            "error message should mention 'invalid method'"
        );
    }

    #[tokio::test]
    async fn test_get_turn_detail_includes_ai_classification_when_present() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        // Add an ai classification directly.
        store
            .upsert_classification(
                &turn_id,
                "planning",
                1.0,
                "ai",
                None,
                None,
                &[],
                Some("AI labelled this as planning"),
                None,
            )
            .await
            .expect("ai classification");

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/turns/{turn_id}")).await;
        response.assert_status_ok();

        let json = response.json::<serde_json::Value>();
        let turn = &json["turn"];

        // Heuristic still intact.
        assert_eq!(turn["classification"]["category_id"].as_str().unwrap(), "generation");

        // AI classification should be present.
        let ai = &turn["ai_classification"];
        assert_eq!(ai["category_id"].as_str().unwrap(), "planning");
        assert_eq!(ai["method"].as_str().unwrap(), "ai");
        assert_eq!(ai["notes"].as_str().unwrap(), "AI labelled this as planning");

        // Human classification should be absent.
        assert!(turn["human_classification"].is_null());
    }

    #[tokio::test]
    async fn test_get_turn_detail_ai_classification_is_null_when_not_present() {
        let store = make_store().await;
        let (_session_id, turn_id) = make_session_with_turn(&store).await;

        let state = Arc::new(AppState { store });
        let server = TestServer::new(router(state));

        let response = server.get(&format!("/api/turns/{turn_id}")).await;
        response.assert_status_ok();

        let json = response.json::<serde_json::Value>();
        assert!(
            json["turn"]["ai_classification"].is_null(),
            "ai_classification should be null when not set"
        );
    }
}
