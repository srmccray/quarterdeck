mod commands;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod init;
mod submit;

#[derive(Parser)]
#[command(
    name = "quarterdeck",
    about = "Engineering intelligence for AI-assisted development"
)]
struct Cli {
    /// Override the data directory (default: platform-appropriate user data dir)
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Output results as JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize Quarterdeck: detect AI tools, install hooks, create local store
    Init {
        /// Project directory (default: current directory)
        #[arg(long, default_value = ".")]
        project_dir: PathBuf,

        /// Install hooks in .claude/settings.json (project-level) instead of user-level
        #[arg(long)]
        project: bool,

        /// Initialize store only, skip hook installation
        #[arg(long)]
        no_hooks: bool,
    },

    /// Show local store health and recent activity
    Status {
        /// Print output as JSON
        #[arg(long)]
        json: bool,
    },

    /// View turns, classifications, and file references
    Inspect {
        /// Number of turns to show (default: 10)
        #[arg(long, default_value_t = 10)]
        limit: i64,
        /// Filter to a specific session (session_key or UUID prefix)
        #[arg(long)]
        session: Option<String>,
        /// Filter by classification category slug
        #[arg(long)]
        category: Option<String>,
        /// Include file references and evidence strings for each turn
        #[arg(long)]
        full: bool,
        /// Print output as JSON
        #[arg(long)]
        json: bool,
    },

    /// Re-run classifier against stored turns
    Classify {
        /// Re-classify all turns, replacing existing heuristic classifications
        #[arg(long)]
        reclassify: bool,
        /// Compute classifications but do not persist
        #[arg(long)]
        dry_run: bool,
        /// Print output as JSON
        #[arg(long)]
        json: bool,
        /// Path to a TOML classifier config file (overrides built-in defaults).
        /// Also read from the QUARTERDECK_CLASSIFIER_CONFIG environment variable.
        #[arg(long, env = "QUARTERDECK_CLASSIFIER_CONFIG")]
        classifier_config: Option<PathBuf>,
    },

    /// Show classifier accuracy by version (compared to human/AI ground truth)
    Accuracy {
        /// Print output as JSON
        #[arg(long)]
        json: bool,
        /// Show confusion matrix for a specific version (short hash or full hash)
        #[arg(long)]
        version: Option<String>,
    },

    /// Pause capture (events are silently dropped while paused)
    Pause,

    /// Resume capture
    Resume,

    /// Launch local web UI on localhost:9400
    Ui {
        /// Port to listen on
        #[arg(long, default_value_t = 9400)]
        port: u16,

        /// Open browser automatically after starting
        #[arg(long)]
        open: bool,
    },

    /// Accept events from Claude Code hooks via stdin
    Hook {
        /// Hook type: session-start, session-end, post-tool-use, user-prompt-submit, pre-compact
        hook_type: String,
    },

    /// Export classification comparison data for analysis
    ExportLabels {
        /// Output format: json (default) or csv
        #[arg(long, default_value = "json")]
        format: String,

        /// Filter to a specific session UUID
        #[arg(long)]
        session: Option<String>,

        /// Only include turns that have a human classification
        #[arg(long)]
        reviewed_only: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { project_dir, project, no_hooks } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            init::run(&project_dir, data_dir, project, no_hooks).await
        }
        Commands::Hook { hook_type } => submit::run_hook(&hook_type).await,
        Commands::Status { json } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::status::run(&data_dir, json || cli.json).await
        }
        Commands::Inspect { limit, session, category, full, json } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::inspect::run(&data_dir, limit, session, category, full, json || cli.json)
                .await
        }
        Commands::Classify { reclassify, dry_run, json, classifier_config } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::classify::run(
                &data_dir,
                reclassify,
                dry_run,
                json || cli.json,
                classifier_config.as_deref(),
            )
            .await
        }
        Commands::Accuracy { json, version } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::accuracy::run(&data_dir, json || cli.json, version.as_deref()).await
        }
        Commands::Pause => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::pause::run_pause(&data_dir).await
        }
        Commands::Resume => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::pause::run_resume(&data_dir).await
        }
        Commands::Ui { port, open } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            commands::ui::run(&data_dir, port, open).await
        }
        Commands::ExportLabels { format, session, reviewed_only } => {
            let data_dir = resolve_data_dir(cli.data_dir)?;
            let fmt = format
                .parse::<commands::export_labels::ExportFormat>()
                .map_err(|e| anyhow::anyhow!("--format: {e}"))?;
            commands::export_labels::run(&data_dir, fmt, session, reviewed_only).await
        }
    }
}

/// Resolve the data directory: explicit `--data-dir` flag, then platform default.
///
/// Platform defaults:
/// - macOS: `~/Library/Application Support/quarterdeck/`
/// - Linux/other: `~/.local/share/quarterdeck/` (XDG_DATA_HOME/quarterdeck/)
fn resolve_data_dir(override_path: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = override_path {
        return Ok(p);
    }

    let base = dirs::data_dir()
        .ok_or_else(|| anyhow::anyhow!("could not determine platform data directory"))?;

    Ok(base.join("quarterdeck"))
}
