//! Filesystem watcher: monitors the Croniqfile for changes and signals reload.
//!
//! Uses `notify` to watch the config file. On modification, sends a signal
//! through a tokio channel so the scheduler task can reload the configuration.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::event::{ModifyKind, RenameMode};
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
            && touches_config(&event, &watched)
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

/// Does `event` change the config file itself?
///
/// The watch is on the file's directory (editors save by writing a temporary
/// file and renaming it over the original, which a watch on the file would
/// lose), so it sees every file there. It used to signal on all of them: with
/// `croniq.db` next to the Croniqfile, every SQLite WAL write reloaded the
/// configuration (review 2026-12-15).
///
/// Only a create or modify whose path is the config counts. For a rename
/// that is the destination: `RenameMode::To` carries it alone, `Both` as the
/// second path, and the source side (`From`, the first path of `Both`) is a
/// file leaving — renaming the Croniqfile away is not a new configuration.
/// Paths are compared by file name: the watch is non-recursive, so every
/// event is in the config's directory, and the backends spell that directory
/// differently (`\\?\` prefixes on Windows, `/private` on macOS) from the
/// canonical path.
fn touches_config(event: &Event, config: &Path) -> bool {
    let Some(name) = config.file_name() else {
        return false;
    };
    let candidates: &[PathBuf] = match event.kind {
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => &[],
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            event.paths.get(1..).unwrap_or(&[])
        }
        EventKind::Modify(_) | EventKind::Create(_) => &event.paths,
        _ => &[],
    };
    candidates.iter().any(|p| p.file_name() == Some(name))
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

        // The tmp file is written and its events drained first: writing it
        // must not count, so only the rename can produce the signal.
        let tmp = dir.path().join("Croniqfile.tmp");
        std::fs::write(&tmp, "job a { every 15m }\n").unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        while rx.try_recv().is_ok() {}
        std::fs::rename(&tmp, &path).unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("a save-by-rename signals a reload")
            .unwrap();
        assert_eq!(got, path.canonicalize().unwrap());
    }

    /// Review 2026-12-15, finding 6: the watch is on the Croniqfile's
    /// directory, and every event in it signalled — with `croniq.db` next to
    /// the Croniqfile, each WAL write reloaded the configuration.
    #[tokio::test]
    async fn other_files_in_the_directory_do_not_signal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Croniqfile");
        std::fs::write(&path, "job a { every 5m }\n").unwrap();
        let mut rx = watch_config(&path).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;

        std::fs::write(dir.path().join("croniq.db-wal"), b"page").unwrap();
        std::fs::write(dir.path().join("Croniqfile.tmp"), "draft\n").unwrap();
        std::fs::rename(
            dir.path().join("Croniqfile.tmp"),
            dir.path().join("Croniqfile.bak"),
        )
        .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(700), rx.recv())
                .await
                .is_err(),
            "a write to another file signalled a reload"
        );
    }

    /// The rename shapes the backends report, without depending on which one
    /// the test host has: the destination counts, the source does not.
    #[test]
    fn a_rename_counts_on_its_destination_side_only() {
        use notify::event::{CreateKind, DataChange};
        let config = Path::new("/etc/croniq/Croniqfile");
        let tmp = PathBuf::from("/etc/croniq/Croniqfile.tmp");
        let event = |kind, paths: Vec<PathBuf>| Event {
            kind,
            paths,
            attrs: Default::default(),
        };
        let rename = |mode| EventKind::Modify(ModifyKind::Name(mode));

        assert!(touches_config(
            &event(rename(RenameMode::Both), vec![tmp.clone(), config.into()]),
            config
        ));
        assert!(touches_config(
            &event(rename(RenameMode::To), vec![config.into()]),
            config
        ));
        assert!(!touches_config(
            &event(rename(RenameMode::From), vec![config.into()]),
            config
        ));
        assert!(!touches_config(
            &event(rename(RenameMode::Both), vec![config.into(), tmp.clone()]),
            config
        ));
        assert!(touches_config(
            &event(
                EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                vec![config.into()]
            ),
            config
        ));
        assert!(!touches_config(
            &event(EventKind::Create(CreateKind::File), vec![tmp]),
            config
        ));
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
