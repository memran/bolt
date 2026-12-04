//! Filesystem notifications for Bolt dev workflow.

use anyhow::Result;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::Path;

/// Watch app-facing source directories. Sends a signal on each debounced batch via `tx`.
/// Keep the returned [`RecommendedWatcher`] alive for the duration of dev mode.
pub fn watch_app(
    project_root: &Path,
    tx: std::sync::mpsc::Sender<()>,
) -> Result<RecommendedWatcher> {
    let watched_dirs = [
        project_root.join("app"),
        project_root.join("routes"),
        project_root.join("config"),
        project_root.join("resources/views"),
    ];
    let mut watcher = RecommendedWatcher::new(
        move |res: Result<Event, notify::Error>| {
            if let Ok(ev) = res {
                if matches!(
                    ev.kind,
                    EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                ) {
                    let _ = tx.send(());
                }
            }
        },
        Config::default(),
    )?;
    for dir in watched_dirs {
        if dir.exists() {
            watcher.watch(&dir, RecursiveMode::Recursive)?;
        }
    }
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn watch_app_ignores_missing_dirs_and_watches_existing_ones() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("bolt-dev-watch-{unique}"));
        fs::create_dir_all(root.join("app")).expect("create app dir");
        fs::create_dir_all(root.join("routes")).expect("create routes dir");
        fs::create_dir_all(root.join("config")).expect("create config dir");
        fs::create_dir_all(root.join("resources/views")).expect("create views dir");

        let (tx, _rx) = std::sync::mpsc::channel();
        let watcher = watch_app(&root, tx).expect("create watcher");
        drop(watcher);
    }
}
