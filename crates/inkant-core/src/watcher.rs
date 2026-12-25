//! Debounced filesystem watcher (`notify-debouncer-mini`) paired with a Blake3
//! self-write hash filter so internal atomic writes never trigger watch loops,
//! while external editor atomic temp+rename saves (VS Code / Vim / Obsidian)
//! are reliably detected across Windows (`\\?\` paths), macOS, and Linux.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify_debouncer_mini::{DebounceEventResult, DebouncedEventBatch, Debouncer, new_debouncer};

use crate::{CoreError, SelfWriteFilter, write_atomic_with_hash};

/// Strips Windows extended-length verbatim path prefixes (`\\?\` / `\\?\UNC\`)
/// so `strip_prefix` against watcher event paths behaves consistently across OSes.
pub(crate) fn normalize_watch_path(path: &Path) -> PathBuf {
    if let Some(s) = path.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn read_bytes_with_retry(path: &Path) -> Option<Vec<u8>> {
    const RETRY_DELAYS_MS: [u64; 3] = [0, 15, 35];
    for delay_ms in RETRY_DELAYS_MS {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        match fs::read(path) {
            Ok(bytes) => return Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
            Err(_) => continue,
        }
    }
    None
}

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
        let canonical_root = normalize_watch_path(
            &fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.to_path_buf()),
        );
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

            // Deduplicate event paths within a single debounced batch.
            let mut batch_seen: HashSet<PathBuf> = HashSet::with_capacity(events.len());
            for ev in events {
                let path = normalize_watch_path(&ev.path);
                if !batch_seen.insert(path.clone()) {
                    continue;
                }
                let rel = path.strip_prefix(&root_for_cb).unwrap_or(&path);
                if is_ignored_path(rel) {
                    continue;
                }
                if !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                {
                    continue;
                }

                if !path.exists() {
                    let _ = tx.send(VaultEvent::Removed(path));
                    continue;
                }

                let canonical =
                    normalize_watch_path(&fs::canonicalize(&path).unwrap_or_else(|_| path.clone()));

                // Fast path: when no internal self-writes are pending, skip disk read + Blake3!
                let filter_empty = {
                    let mut guard = filter_cb.lock().unwrap_or_else(|e| e.into_inner());
                    guard.is_empty()
                };
                if filter_empty {
                    let _ = tx.send(VaultEvent::Modified(canonical));
                    continue;
                }

                let Some(bytes) = read_bytes_with_retry(&path) else {
                    continue;
                };
                let hash = blake3::hash(&bytes).to_hex().to_string();

                let ignored = {
                    let mut guard = filter_cb.lock().unwrap_or_else(|e| e.into_inner());
                    guard.should_ignore_any(&[&canonical, &path], &hash)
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
    /// before disk rename (computed once) so the watcher ignores our own write.
    pub fn write_atomic_tracked(&self, target: &Path, content: &str) -> Result<String, CoreError> {
        let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
        let norm_target = normalize_watch_path(target);
        let parent_canonical = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| normalize_watch_path(&p).join(target.file_name().unwrap_or_default()));

        {
            let mut guard = self.filter.lock().unwrap_or_else(|e| e.into_inner());
            guard.record(norm_target.clone(), hash.clone());
            if let Some(ref canon) = parent_canonical
                && canon != &norm_target
            {
                guard.record(canon.clone(), hash.clone());
            }
        }

        let res = write_atomic_with_hash(target, content, hash);
        if res.is_err() {
            let mut guard = self.filter.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&norm_target);
            if let Some(ref canon) = parent_canonical {
                guard.remove(canon);
            }
        }
        res
    }

    /// Receives the next external vault event waiting up to `timeout`.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<VaultEvent> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Blocks efficiently (zero CPU polling) until at least one external vault event arrives,
    /// coalescing any additional already-queued events into a single batch.
    /// Returns `None` once the watcher channel closes.
    pub fn recv_events_blocking(&self) -> Option<Vec<VaultEvent>> {
        let first = self.rx.recv().ok()?;
        let mut batch = vec![first];
        while let Ok(ev) = self.rx.try_recv() {
            batch.push(ev);
        }
        Some(batch)
    }

    /// Blocks efficiently until external vault changes arrive and returns the deduplicated
    /// list of affected Markdown paths (`Vec::new()` signals a full rescan event).
    /// Returns `None` once the watcher channel closes.
    pub fn recv_batch(&self) -> Option<Vec<PathBuf>> {
        let events = self.recv_events_blocking()?;
        let mut seen: HashSet<PathBuf> = HashSet::with_capacity(events.len());
        let mut paths = Vec::with_capacity(events.len());
        for ev in events {
            match ev {
                VaultEvent::Modified(p) | VaultEvent::Removed(p) => {
                    if seen.insert(p.clone()) {
                        paths.push(p);
                    }
                }
                VaultEvent::Rescan => return Some(Vec::new()),
            }
        }
        Some(paths)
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
    use crate::write_atomic;
    use tempfile::tempdir;

    #[test]
    fn normalizes_windows_verbatim_paths_and_respects_hidden_parent_dirs() {
        assert_eq!(
            normalize_watch_path(Path::new(r"\\?\C:\Users\alice\.config\inkant")),
            Path::new(r"C:\Users\alice\.config\inkant")
        );
        assert_eq!(
            normalize_watch_path(Path::new(r"\\?\UNC\server\share\vault")),
            Path::new(r"\\server\share\vault")
        );

        let root = Path::new("/home/alice/.config/inkant");
        let file = Path::new("/home/alice/.config/inkant/demo.MD");
        let rel = file.strip_prefix(root).unwrap_or(file);
        assert!(
            !is_ignored_path(rel),
            "files under hidden parent dirs must not be ignored after prefix strip: {rel:?}"
        );

        let hidden_inside = Path::new("/home/alice/.config/inkant/.inkant/cache.md");
        let rel_hidden = hidden_inside.strip_prefix(root).unwrap_or(hidden_inside);
        assert!(is_ignored_path(rel_hidden));
    }

    #[test]
    fn ignores_self_writes_but_detects_external_atomic_rename_and_uppercase_md() {
        let dir = tempdir().expect("tempdir");
        // Place vault inside a hidden parent directory to verify hidden-parent safety!
        let hidden_vault = dir.path().join(".inkant-hidden-parent").join("vault");
        fs::create_dir_all(&hidden_vault).unwrap();

        let watcher =
            VaultWatcher::start(&hidden_vault, Duration::from_millis(60)).expect("watcher start");

        // 1. Self-initiated atomic write must produce ZERO watcher events.
        let self_file = hidden_vault.join("self-note.md");
        watcher
            .write_atomic_tracked(&self_file, "---\nid: a\ntitle: A\n---\n\nhello")
            .expect("tracked write");
        std::thread::sleep(Duration::from_millis(220));
        assert!(
            watcher.drain_events().is_empty(),
            "self-write should be filtered by Blake3 digest"
        );

        // 2. External editor atomic temp+rename (including uppercase .MD) MUST be detected.
        let ext_file = hidden_vault.join("EXTERNAL.MD");
        write_atomic(&ext_file, "---\nid: ext\ntitle: Ext\n---\n\nexternal edit")
            .expect("external atomic write");
        let ev = watcher.recv_timeout(Duration::from_secs(2));
        assert!(
            matches!(ev, Some(VaultEvent::Modified(ref p)) if p.file_name() == ext_file.file_name()),
            "expected external Modified event, got {ev:?}"
        );

        // 3. Blocking recv_batch wakes on external write without polling.
        let batch_file = hidden_vault.join("batch-note.md");
        let batch_clone = batch_file.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            write_atomic(
                &batch_clone,
                "---\nid: batch\ntitle: Batch\n---\n\nhello batch",
            )
            .expect("batch write");
        });
        let paths = watcher.recv_batch().expect("recv_batch returns paths");
        writer.join().expect("writer join");
        assert!(
            paths
                .iter()
                .any(|p| p.file_name() == batch_file.file_name()),
            "expected batch-note.md in {paths:?}"
        );
    }
}
