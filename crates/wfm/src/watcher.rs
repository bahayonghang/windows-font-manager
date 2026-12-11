//! Recursive debounced **Library** directory watcher backed by the `notify` crate.
//!
//! Watches the active **Library** folder recursively, filters out read-only `Access`
//! events (so font preview rasterization never triggers feedback loops), coalesces
//! rapid filesystem bursts over a ~350 ms debounce window, and cleanly tears down
//! the OS watcher and background thread on drop or library switch.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use notify::{
    Config as NotifyConfig, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use thiserror::Error;

/// Default debounce window for coalescing filesystem notifications (~350 ms).
pub const DEFAULT_WATCH_DEBOUNCE: Duration = Duration::from_millis(350);

#[derive(Debug, Error)]
pub enum WatcherError {
    #[error("library watch path does not exist: {0}")]
    PathMissing(PathBuf),
    #[error("filesystem watcher error: {0}")]
    Notify(#[from] notify::Error),
    #[error("failed to spawn watcher debounce thread: {0}")]
    Spawn(#[from] std::io::Error),
}

/// Coalesced batch of changed paths emitted after the debounce window settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchEventBatch {
    pub library_path: PathBuf,
    pub changed_paths: Vec<PathBuf>,
}

enum WorkerMsg {
    Event(Event),
    Shutdown,
}

/// Active recursive directory watcher with built-in debouncing.
pub struct LibraryWatcher {
    library_path: PathBuf,
    watcher: Option<RecommendedWatcher>,
    tx: Option<Sender<WorkerMsg>>,
    worker: Option<JoinHandle<()>>,
}

impl LibraryWatcher {
    /// Start watching `library_path` recursively with the default (~350 ms) debounce window.
    pub fn start_default<F>(library_path: PathBuf, on_change: F) -> Result<Self, WatcherError>
    where
        F: Fn(WatchEventBatch) + Send + 'static,
    {
        Self::start(library_path, DEFAULT_WATCH_DEBOUNCE, on_change)
    }

    /// Start watching `library_path` recursively with an explicit `debounce` duration.
    pub fn start<F>(
        library_path: PathBuf,
        debounce: Duration,
        on_change: F,
    ) -> Result<Self, WatcherError>
    where
        F: Fn(WatchEventBatch) + Send + 'static,
    {
        if !library_path.exists() {
            return Err(WatcherError::PathMissing(library_path));
        }

        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let callback_tx = tx.clone();
        let mut watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| {
                if let Ok(event) = res
                    && is_relevant_event(&event)
                {
                    let _ = callback_tx.send(WorkerMsg::Event(event));
                }
            },
            NotifyConfig::default(),
        )?;

        watcher.watch(&library_path, RecursiveMode::Recursive)?;

        let watched_for_thread = library_path.clone();
        let worker = thread::Builder::new()
            .name("wfm-library-watcher".into())
            .spawn(move || {
                debounce_loop(watched_for_thread, debounce, rx, on_change);
            })?;

        Ok(Self {
            library_path,
            watcher: Some(watcher),
            tx: Some(tx),
            worker: Some(worker),
        })
    }

    /// Return the directory currently being watched.
    pub fn watched_path(&self) -> &Path {
        &self.library_path
    }

    /// Stop watching immediately and join the debounce thread.
    pub fn stop(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        // Drop the OS watcher first so no further filesystem events can be emitted.
        drop(self.watcher.take());
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(WorkerMsg::Shutdown);
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LibraryWatcher {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Manages a single active [`LibraryWatcher`], guaranteeing the old watcher is cleanly
/// stopped and dropped before starting a watcher on a newly active **Library**.
#[derive(Default)]
pub struct LibraryWatchManager {
    active: Option<LibraryWatcher>,
}

impl LibraryWatchManager {
    pub fn new() -> Self {
        Self { active: None }
    }

    /// Drop any active watcher and start watching `library_path` with `debounce`.
    pub fn watch_library<F>(
        &mut self,
        library_path: PathBuf,
        debounce: Duration,
        on_change: F,
    ) -> Result<(), WatcherError>
    where
        F: Fn(WatchEventBatch) + Send + 'static,
    {
        // Always drop the previous watcher BEFORE registering the new one.
        self.stop();
        let next = LibraryWatcher::start(library_path, debounce, on_change)?;
        self.active = Some(next);
        Ok(())
    }

    /// Stop watching the current library, if any.
    pub fn stop(&mut self) {
        if let Some(prev) = self.active.take() {
            prev.stop();
        }
    }

    /// Return the currently watched library directory, if active.
    pub fn watched_path(&self) -> Option<&Path> {
        self.active.as_ref().map(LibraryWatcher::watched_path)
    }
}

fn is_relevant_event(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) | EventKind::Any
    )
}

fn debounce_loop<F>(
    library_path: PathBuf,
    debounce: Duration,
    rx: mpsc::Receiver<WorkerMsg>,
    on_change: F,
) where
    F: Fn(WatchEventBatch) + Send + 'static,
{
    while let Ok(WorkerMsg::Event(first)) = rx.recv() {
        let mut pending: BTreeSet<PathBuf> = first.paths.into_iter().collect();
        let mut shutting_down = false;

        loop {
            match rx.recv_timeout(debounce) {
                Ok(WorkerMsg::Event(ev)) => {
                    for path in ev.paths {
                        pending.insert(path);
                    }
                }
                Ok(WorkerMsg::Shutdown) => {
                    shutting_down = true;
                    break;
                }
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => {
                    shutting_down = true;
                    break;
                }
            }
        }

        if shutting_down {
            break;
        }

        on_change(WatchEventBatch {
            library_path: library_path.clone(),
            changed_paths: pending.into_iter().collect(),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    use font_core::test_fixtures::{TestFontSpec, build_ttf};
    use tempfile::TempDir;

    use super::{LibraryWatchManager, LibraryWatcher};

    #[test]
    fn watcher_detects_new_font_file_in_temp_library_with_debouncing() {
        let tmp = TempDir::new().unwrap();
        let lib_dir = tmp.path().join("lib");
        fs::create_dir_all(&lib_dir).unwrap();

        let (tx, rx) = mpsc::channel();
        let watcher =
            LibraryWatcher::start(lib_dir.clone(), Duration::from_millis(180), move |batch| {
                let _ = tx.send(batch);
            })
            .unwrap();

        // Write two files rapidly; debouncing should coalesce them into a single batch.
        let f1 = lib_dir.join("WatchedA.ttf");
        let f2 = lib_dir.join("WatchedB.ttf");
        fs::write(&f1, build_ttf(&TestFontSpec::regular("Watched A"))).unwrap();
        fs::write(&f2, build_ttf(&TestFontSpec::regular("Watched B"))).unwrap();

        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("watcher should emit debounced event batch");
        assert_eq!(batch.library_path, lib_dir);
        assert!(
            !batch.changed_paths.is_empty(),
            "batch should report changed paths"
        );

        watcher.stop();
    }

    #[test]
    fn watch_manager_drops_old_watcher_when_switching_libraries() {
        let tmp = TempDir::new().unwrap();
        let lib_a = tmp.path().join("lib_a");
        let lib_b = tmp.path().join("lib_b");
        fs::create_dir_all(&lib_a).unwrap();
        fs::create_dir_all(&lib_b).unwrap();

        let (tx_a, rx_a) = mpsc::channel();
        let (tx_b, rx_b) = mpsc::channel();

        let mut mgr = LibraryWatchManager::new();
        mgr.watch_library(lib_a.clone(), Duration::from_millis(120), move |batch| {
            let _ = tx_a.send(batch);
        })
        .unwrap();
        assert_eq!(mgr.watched_path(), Some(lib_a.as_path()));

        // Switch to Library B: Library A watcher must be dropped cleanly first.
        mgr.watch_library(lib_b.clone(), Duration::from_millis(120), move |batch| {
            let _ = tx_b.send(batch);
        })
        .unwrap();
        assert_eq!(mgr.watched_path(), Some(lib_b.as_path()));

        // Writing to A should NOT trigger rx_a (sender dropped when watcher A stopped).
        fs::write(
            lib_a.join("Old.ttf"),
            build_ttf(&TestFontSpec::regular("Old")),
        )
        .unwrap();
        assert!(
            rx_a.recv_timeout(Duration::from_millis(300)).is_err(),
            "old watcher must not emit events after switch"
        );

        // Writing to B MUST trigger rx_b.
        fs::write(
            lib_b.join("New.ttf"),
            build_ttf(&TestFontSpec::regular("New")),
        )
        .unwrap();
        let batch_b = rx_b
            .recv_timeout(Duration::from_secs(5))
            .expect("new library watcher should emit event");
        assert_eq!(batch_b.library_path, lib_b);

        mgr.stop();
        assert_eq!(mgr.watched_path(), None);
    }
}
