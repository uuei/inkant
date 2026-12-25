//! Debounced filesystem watcher (`notify-debouncer-mini`) paired with a Blake3
//! self-write hash filter so internal atomic writes never trigger watch loops,
//! while external editor atomic temp+rename saves (VS Code / Vim / Obsidian)
//! are reliably detected.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};

use crate::{CoreError, SelfWriteFilter, write_atomic};

/// High-level change notifications emitted by [`VaultWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultEvent {
    Modified(PathBuf),
    Removed(PathBuf),
    Rescan,
}

/// Watches a Markdown vault directory with Blake3 self-write loop prevention.
pub struct VaultWatcher {
    _debouncer: Debouncer<notify::RecommendedWatcher>,
    filter: Arc<Mutex<SelfWriteFilter>>,
    rx: Receiver<VaultEvent>,
}

impl VaultWatcher {
    /// Starts recursively watching `vault_root` with the specified debounce interval.
    pub fn start(vault_root: &Path, debounce: Duration) -> Result<Self, CoreError> {
        let canonical_root =
            fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.to_path_buf());
        let filter = Arc::new(Mutex::new(SelfWriteFilter::default()));
        let filter_cb = Arc::clone(&filter);
        let (tx, rx) = mpsc::channel::<VaultEvent>();

        let root_for_cb = canonical_root.clone();
        let mut debouncer = new_debouncer(debounce, move |res: DebounceEventResult| {
            let Ok(batch) = res else {
                return;
            };
            let events = match batch {
                DebouncedEventBatch::Events(ev) => ev,
                DebouncedEventBatch::Rescan => {
                    let _ = tx.send(VaultEvent::Rescan);
                    return;
                }
                _ => return,
            };
            for ev in events {
                let path = ev.path;
                let rel = path.strip_prefix(&root_for_cb).unwrap_or(&path);
                if is_ignored_path(rel) {
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }

                if !path.exists() {
                    let _ = tx.send(VaultEvent::Removed(path));
                    continue;
                }

                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let hash = blake3::hash(&bytes).to_hex().to_string();
                let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());

                let ignored = {
                    let mut guard = filter_cb.lock().unwrap_or_else(|e| e.into_inner());
                    guard.should_ignore(&canonical, &hash) || guard.should_ignore(&path, &hash)
                };
                if !ignored {
                    let _ = tx.send(VaultEvent::Modified(canonical));
                }
            }
        })
        .map_err(|e| std::io::Error::other(e.to_string()))?;

        debouncer
            .watcher()
            .watch(&canonical_root, notify::RecursiveMode::Recursive)
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        Ok(Self {
            _debouncer: debouncer,
            filter,
            rx,
        })
    }

    /// Writes `content` atomically to `target` while registering its Blake3 digest
    /// before disk rename so the watcher ignores our own write.
    pub fn write_atomic_tracked(&self, target: &Path, content: &str) -> Result<String, CoreError> {
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        let parent_canonical = target
            .parent()
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| p.join(target.file_name().unwrap_or_default()));

        {
            let mut guard = self.filter.lock().unwrap_or_else(|e| e.into_inner());
            guard.record(target.to_path_buf(), hash.clone());
            if let Some(canon) = parent_canonical {
                guard.record(canon, hash.clone());
            }
        }
        write_atomic(target, content)
    }

    /// Receives the next external vault event waiting up to `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<VaultEvent> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Drains all currently queued external events without blocking.
    pub fn drain_events(&self) -> Vec<VaultEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }
}

fn is_ignored_path(rel_path: &Path) -> bool {
    rel_path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.starts_with('.') && s != "." && s != "..")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn ignores_self_writes_but_detects_external_atomic_rename() {
        let dir = tempdir().expect("tempdir");
        let watcher =
            VaultWatcher::start(dir.path(), Duration::from_millis(60)).expect("watcher start");

        // 1. Self-initiated atomic write must produce ZERO watcher events.
        let self_file = dir.path().join("self-note.md");
        watcher
            .write_atomic_tracked(&self_file, "---\nid: a\ntitle: A\n---\n\nhello")
            .expect("tracked write");
        std::thread::sleep(Duration::from_millis(220));
        assert!(
            watcher.drain_events().is_empty(),
            "self-write should be filtered by Blake3 digest"
        );

        // 2. External editor atomic temp+rename MUST be detected.
        let ext_file = dir.path().join("external.md");
        write_atomic(&ext_file, "---\nid: ext\ntitle: Ext\n---\n\nexternal edit")
            .expect("external atomic write");
        let ev = watcher.recv_timeout(Duration::from_secs(2));
        assert!(
            matches!(ev, Some(VaultEvent::Modified(ref p)) if p.file_name() == ext_file.file_name()),
            "expected external Modified event, got {ev:?}"
        );
    }
}
