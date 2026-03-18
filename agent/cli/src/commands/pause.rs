use std::path::Path;

use anyhow::Result;
use quarterdeck_core::agent::CoreAgent;

/// Run the `pause` command — stop all event capture.
pub async fn run_pause(data_dir: &Path) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    agent.pause().await?;
    println!("Capture paused. No events will be captured until resumed.");
    println!("  Run `quarterdeck resume` to restart capture.");
    Ok(())
}

/// Run the `resume` command — restart event capture.
pub async fn run_resume(data_dir: &Path) -> Result<()> {
    let agent = CoreAgent::new(data_dir.to_path_buf()).await?;
    agent.resume().await?;
    println!("Capture resumed. Events are being captured.");
    Ok(())
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use quarterdeck_core::agent::CoreAgent;

    #[tokio::test]
    async fn test_pause_sets_paused_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run_pause(tmp.path()).await.expect("pause");

        let agent = CoreAgent::new(tmp.path().to_path_buf())
            .await
            .expect("agent");
        assert!(
            agent.is_paused().await.expect("is_paused"),
            "agent should be paused after pause command"
        );
    }

    #[tokio::test]
    async fn test_resume_clears_paused_state() {
        let tmp = tempfile::tempdir().expect("tempdir");

        // First pause...
        run_pause(tmp.path()).await.expect("pause");
        // ...then resume.
        run_resume(tmp.path()).await.expect("resume");

        let agent = CoreAgent::new(tmp.path().to_path_buf())
            .await
            .expect("agent");
        assert!(
            !agent.is_paused().await.expect("is_paused"),
            "agent should not be paused after resume command"
        );
    }

    #[tokio::test]
    async fn test_pause_idempotent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        run_pause(tmp.path()).await.expect("first pause");
        run_pause(tmp.path()).await.expect("second pause");

        let agent = CoreAgent::new(tmp.path().to_path_buf())
            .await
            .expect("agent");
        assert!(agent.is_paused().await.expect("is_paused"));
    }
}
