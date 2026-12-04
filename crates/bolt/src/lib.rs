//! Library entry for generated Bolt applications (`cargo run`).

use anyhow::Result;
use std::path::PathBuf;

/// Run the Bolt server using `bolt.toml` in the current working directory.
pub async fn run() -> Result<()> {
    bolt_http::run_from_cwd(false, None).await?;
    Ok(())
}

/// Run with dev features (error traces; use with `bolt dev` watcher externally).
pub async fn run_dev() -> Result<()> {
    bolt_http::run_from_cwd(true, None).await?;
    Ok(())
}

/// Run with explicit project root (for tests).
pub async fn run_in_dir(root: PathBuf, dev: bool) -> Result<()> {
    bolt_http::run_project(root, dev, None).await?;
    Ok(())
}
