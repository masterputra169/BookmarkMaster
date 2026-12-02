//! Background Inbox folder watcher (`notify`).
//!
//! Any `.json`, `.js`, `.txt`, `.csv`, or `.zip` export dropped into the configured Inbox folder
//! is detected, waited on until its file size stabilizes, SHA-256 deduplicated, and imported.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

const SUPPORTED_EXTS: &[&str] = &["json", "js", "txt", "csv", "zip"];

pub struct FolderWatcher {
    _watcher: RecommendedWatcher,
    stop: tokio::sync::oneshot::Sender<()>,
}

impl FolderWatcher {
    pub fn start<F>(dir: PathBuf, rt: &tokio::runtime::Handle, on_file: F) -> anyhow::Result<Self>
    where
        F: Fn(PathBuf) + Send + Sync + 'static,
    {
        std::fs::create_dir_all(&dir)?;
        let (tx, mut rx) = mpsc::unbounded_channel::<PathBuf>();

        let tx_cb = tx.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            if matches!(
                ev.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
            ) {
                for p in ev.paths {
                    if is_supported_file(&p) {
                        let _ = tx_cb.send(p);
                    }
                }
            }
        })?;
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;

        // Initial scan of files already sitting in Inbox
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if is_supported_file(&p) {
                    let _ = tx.send(p);
                }
            }
        }

        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let cb = Arc::new(on_file);
        rt.spawn(async move {
            let mut in_flight: HashSet<PathBuf> = HashSet::new();
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    maybe = rx.recv() => {
                        let Some(path) = maybe else { break };
                        if !in_flight.insert(path.clone()) {
                            continue;
                        }
                        let cb = Arc::clone(&cb);
                        let p = path.clone();
                        // Wait until file copy settles (two identical size reads 700ms apart)
                        if wait_file_stable(&p).await {
                            let _ = tokio::task::spawn_blocking(move || cb(p)).await;
                        }
                        in_flight.remove(&path);
                    }
                }
            }
        });

        Ok(Self {
            _watcher: watcher,
            stop: stop_tx,
        })
    }

    pub fn stop(self) {
        let _ = self.stop.send(());
    }
}

fn is_supported_file(p: &Path) -> bool {
    if !p.is_file() {
        return false;
    }
    let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.ends_with(".tmp") || name.ends_with(".part") || name.ends_with(".crdownload") {
        return false;
    }
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

async fn wait_file_stable(p: &Path) -> bool {
    let mut prev: Option<u64> = None;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let Ok(m) = tokio::fs::metadata(p).await else {
            return false;
        };
        if m.len() == 0 {
            continue;
        }
        if prev == Some(m.len()) {
            return true;
        }
        prev = Some(m.len());
    }
    prev.is_some()
}
