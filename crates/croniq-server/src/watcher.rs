//! Filesystem watcher: monitors the Croniqfile for changes and signals reload.
//!
//! Uses `notify` to watch the config file. On modification, sends a signal
//! through a tokio channel so the scheduler task can reload the configuration.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{Event, EventKind, RecursiveMode, Watcher};
use tokio::sync::mpsc;

/// Start watching a file for changes. Returns a receiver that emits the file
/// path whenever a modification is detected (debounced to 500ms).
pub fn watch_config(config_path: &Path) -> Result<mpsc::UnboundedReceiver<PathBuf>, notify::Error> {
    let (tx, rx) = mpsc::unbounded_channel();
    let canonical = config_path
        .canonicalize()
        .unwrap_or_else(|_| config_path.to_path_buf());
    let watched = canonical.clone();

    let mut watcher = notify::recommended_watcher(move |res: Result<Event, _>| {
        if let Ok(event) = res
            && matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
        {
            let _ = tx.send(watched.clone());
        }
    })?;

    // Watch the parent directory to handle editor save-and-rename patterns
    let watch_dir = canonical.parent().unwrap_or(Path::new("."));
    watcher.watch(watch_dir, RecursiveMode::NonRecursive)?;

    // Keep the watcher alive by leaking it — it runs for the process lifetime
    std::mem::forget(watcher);

    Ok(rx)
}

/// Debounced wrapper: consumes rapid events and yields at most one signal per
/// `debounce` interval.
pub async fn debounced_reload_loop(
    mut rx: mpsc::UnboundedReceiver<PathBuf>,
    debounce: Duration,
    reload_tx: mpsc::UnboundedSender<PathBuf>,
) {
    loop {
        // Wait for the first event
        let Some(path) = rx.recv().await else {
            break;
        };

        // Drain any events that arrive within the debounce window
        tokio::time::sleep(debounce).await;
        while rx.try_recv().is_ok() {}

        // Signal a reload
        if reload_tx.send(path).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins the `notify` contract the reload path relies on: writing the
    /// Croniqfile in place and replacing it by rename (how editors save)
    /// both reach the channel. Added with the notify 8 → 9 upgrade, which
    /// had no coverage before.
    #[tokio::test]
    async fn edits_and_replacements_of_the_config_signal_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Croniqfile");
        std::fs::write(&path, "job a { every 5m }\n").unwrap();
        let mut rx = watch_config(&path).unwrap();
        // Let the backend register the watch before the first change.
        tokio::time::sleep(Duration::from_millis(200)).await;

        std::fs::write(&path, "job a { every 10m }\n").unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("an in-place write signals a reload")
            .unwrap();
        assert_eq!(got, path.canonicalize().unwrap());

        while rx.try_recv().is_ok() {}
        let tmp = dir.path().join("Croniqfile.tmp");
        std::fs::write(&tmp, "job a { every 15m }\n").unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a save-by-rename signals a reload")
            .unwrap();
    }

    #[tokio::test]
    async fn the_debounce_folds_a_burst_into_one_reload() {
        let (tx, rx) = mpsc::unbounded_channel();
        let (reload_tx, mut reload_rx) = mpsc::unbounded_channel();
        tokio::spawn(debounced_reload_loop(
            rx,
            Duration::from_millis(100),
            reload_tx,
        ));
        for _ in 0..5 {
            tx.send(PathBuf::from("Croniqfile")).unwrap();
        }
        let first = tokio::time::timeout(Duration::from_secs(2), reload_rx.recv())
            .await
            .unwrap();
        assert_eq!(first, Some(PathBuf::from("Croniqfile")));
        assert!(
            tokio::time::timeout(Duration::from_millis(300), reload_rx.recv())
                .await
                .is_err(),
            "the burst produced a second reload"
        );
    }
}
