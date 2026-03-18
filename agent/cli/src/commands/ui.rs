use std::path::Path;

use anyhow::Result;
use quarterdeck_core::store::Store;

pub async fn run(data_dir: &Path, port: u16, open: bool) -> Result<()> {
    let db_path = data_dir.join("quarterdeck.db");

    if !db_path.exists() {
        anyhow::bail!(
            "No Quarterdeck store found at {}. Run `quarterdeck init` first.",
            db_path.display()
        );
    }

    let store = Store::new(&db_path).await?;
    let url = format!("http://localhost:{port}");

    println!("Quarterdeck UI running at {url}");
    println!("Press Ctrl+C to stop.");

    if open {
        // Best-effort: ignore errors if the browser cannot be opened.
        let _ = open_browser(&url);
    }

    quarterdeck_ui::serve(store, port).await
}

/// Open the given URL in the system default browser.
fn open_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    std::process::Command::new("open").arg(url).spawn()?;

    #[cfg(target_os = "linux")]
    std::process::Command::new("xdg-open").arg(url).spawn()?;

    #[cfg(target_os = "windows")]
    std::process::Command::new("cmd")
        .args(["/c", "start", url])
        .spawn()?;

    Ok(())
}
