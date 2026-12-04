use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const PID_FILE: &str = "storage/bolt.pid";

fn pid_file(root: &Path) -> PathBuf {
    root.join(PID_FILE)
}

fn read_pid(root: &Path) -> Result<Option<u32>> {
    let path = pid_file(root);
    if !path.is_file() {
        return Ok(None);
    }

    let raw = fs::read_to_string(&path)
        .with_context(|| format!("read daemon pid file {}", path.display()))?;
    let pid = raw
        .trim()
        .parse::<u32>()
        .with_context(|| format!("parse daemon pid from {}", path.display()))?;
    Ok(Some(pid))
}

fn write_pid(root: &Path, pid: u32) -> Result<()> {
    let path = pid_file(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create pid directory {}", parent.display()))?;
    }
    fs::write(&path, pid.to_string())
        .with_context(|| format!("write daemon pid file {}", path.display()))?;
    Ok(())
}

fn remove_pid(root: &Path) -> Result<()> {
    let path = pid_file(root);
    if path.exists() {
        fs::remove_file(&path)
            .with_context(|| format!("remove daemon pid file {}", path.display()))?;
    }
    Ok(())
}

fn pid_is_running(pid: u32) -> bool {
    if cfg!(windows) {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                stdout.lines().any(|line| {
                    line.contains(&format!(",\"{pid}\",")) || line.contains(&format!(",{pid},"))
                })
            }
            _ => false,
        }
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
}

fn terminate_pid(pid: u32) {
    if cfg!(windows) {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
    } else {
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }
}

pub async fn start(root: &Path, exe: &Path) -> Result<()> {
    if let Some(pid) = read_pid(root)? {
        if pid_is_running(pid) {
            bail!("daemon already running with pid {pid}");
        }
        remove_pid(root)?;
    }

    let mut child = tokio::process::Command::new(exe)
        .arg("serve")
        .current_dir(root)
        .env("BOLT_PROFILE", "prod")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("spawn daemon server")?;
    let pid = child.id().context("daemon child pid")?;

    for _ in 0..10 {
        if let Some(status) = child.try_wait().context("check daemon child")? {
            bail!("daemon server exited during startup: {status}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    write_pid(root, pid)?;
    tracing::info!("daemon started with pid {pid}");
    Ok(())
}

pub fn stop(root: &Path) -> Result<()> {
    let Some(pid) = read_pid(root)? else {
        bail!("daemon is not running");
    };

    if pid_is_running(pid) {
        terminate_pid(pid);
    }
    remove_pid(root)?;
    tracing::info!("daemon stopped");
    Ok(())
}

pub async fn restart(root: &Path, exe: &Path) -> Result<()> {
    let _ = stop(root);
    start(root, exe).await
}

pub async fn reload(root: &Path, exe: &Path) -> Result<()> {
    restart(root, exe).await
}
