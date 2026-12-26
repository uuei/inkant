//! Inkant (墨咒) Tauri v2 Desktop Backend:
//! - Dual-window architecture: lightweight resident `spotlight` (close-to-hide + system tray)
//!   + lazy/destroyable `studio`
//! - Resident `AppState`: single-copy `VaultSnapshot` (`Vec<AssetSummary>` + O(1) incremental
//!   upsert/remove outside write lock), `RwLock<SearchEngine>`, persistent SQLite WAL connection,
//!   `vault_write_lock` serializing all mutations & syncs, zero-polling blocking `VaultWatcher`
//!   thread (`recv_events_blocking`) emitting `"vault-updated"`, deferred background FTS5 sync &
//!   Jieba warmup, 1.5s TTL + `.git/{HEAD,index}` mtime Git context cache, leaf-lock streaming
//!   LLM cancellation registry (`active_llm_runs`), captured foreground window handle,
//!   transient-error-safe BYOK key cache, and globally lazy `reqwest::Client`
//! - Zero dependency on `inkant-mcp` or `tiktoken-rs`
//! - 100% IPC-contract aligned with `apps/desktop/src/lib/bridge.ts`.

mod platform;

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use futures_util::stream::{self, StreamExt};
use inkant_core::importers::{
    export_rules_one_way, export_skill_one_way, import_cherry_studio_json, import_csv,
    import_obsidian_folder, import_raycast_json,
};
use inkant_core::mcp_config::{McpClientTarget, generate_client_mcp_config};
use inkant_core::presets::seed_starter_vault;
use inkant_core::watcher::{VaultEvent, VaultWatcher};
use inkant_core::{
    AssetFrontmatter, AssetKind, BackupRestoreReport, ConflictPolicy, DiffLine, PromptDoc,
    SelfWriteFilter, SnapshotRecord, VariableSpec, VaultStats, export_vault_backup,
    is_windows_reserved_name, line_diff, list_snapshots, load_vault, open_shadow_cache,
    query_vault_stats, record_asset_usage_with_chars, record_milestone_snapshot, record_snapshot,
    reset_usage_stats, restore_vault_backup, set_snapshot_starred, validate_asset_id,
    write_atomic_with_hash,
};
use inkant_llm::{
    ArenaEntryResult, CompletionRequest, CompletionResult, LlmStreamEvent, ModelProfile,
    PolishSuggestion, PromptHealthReport, ProviderKind, append_few_shot_example,
    default_model_profiles, evaluate_prompt_health, polish_prompt_local, run_arena,
    run_arena_streaming, stream_completion, stream_completion_cancellable,
};
use inkant_os::{
    ForegroundWindowInfo, OsDiagnostics, RestoreOutcome, default_spotlight_hotkey, diagnose_os,
};
use inkant_search::{SearchEngine, SearchFilter, SearchHit, tokenize_for_fts5_fast};
use inkant_security::{
    OsKeyringStore, SecretStore, SensitiveFinding, redact_sensitive_data, scan_sensitive_data,
};
use inkant_template::{
    RenderContext, inspect_template_health, read_pinned_git_context, render_fast,
    resolve_variable_specs,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tokio::sync::watch;

/// Maximum number of concurrent models permitted in a single Side-by-Side Arena run.
const MAX_ARENA_MODELS: usize = 4;
/// Maximum number of `.md` files installed from a single GitHub community pack.
const MAX_PACK_FILES: usize = 50;
/// Maximum size in bytes of any single downloaded GitHub pack `.md` file (256 KiB).
const MAX_PACK_FILE_BYTES: usize = 256 * 1024;
/// Maximum size in bytes of the GitHub repository contents API metadata JSON (2 MiB).
const MAX_PACK_INDEX_JSON_BYTES: usize = 2 * 1024 * 1024;
/// Concurrency level for downloading GitHub pack `.md` files.
const PACK_DOWNLOAD_CONCURRENCY: usize = 8;
/// TTL for cached `git` branch + diff reads during 80ms Spotlight live-preview typing (#41 Opt#4).
const GIT_CACHE_TTL: Duration = Duration::from_millis(1500);
/// Maximum number of pinned Git repositories tracked in the in-memory Git context cache.
const GIT_CACHE_MAX_ENTRIES: usize = 32;
/// Hard upper bound on decoded bytes saved via `save_binary_file_cmd` (16 MiB).
const MAX_BINARY_EXPORT_BYTES: usize = 16 * 1024 * 1024;
/// Metadata key persisted in SQLite `kv_meta` once the starter vault has been seeded or initialized.
const KV_STARTER_SEEDED_KEY: &str = "starter_seeded";

/// Globally shared lazily-initialized HTTP client for GitHub pack downloads (#41 Opt#3).
/// Defers TLS root-certificate initialization off the cold-start path.
static SHARED_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("Inkant-Desktop/0.1")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(20))
        .pool_max_idle_per_host(8)
        .build()
        .expect("valid shared desktop reqwest client")
});

/// Cached Git branch/diff snapshot validated by 1.5s TTL + `.git/HEAD` & `.git/index` mtimes.
#[derive(Debug, Clone)]
struct CachedGitContext {
    branch: String,
    diff: String,
    head_mtime: Option<SystemTime>,
    index_mtime: Option<SystemTime>,
    cached_at: Instant,
}

/// RAII guard that removes a streaming run from `AppState::active_llm_runs` when dropped.
struct ActiveRunGuard {
    state: Arc<AppState>,
    run_id: String,
    tx: watch::Sender<bool>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        let mut runs = self
            .state
            .active_llm_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if runs
            .get(&self.run_id)
            .is_some_and(|existing| existing.same_channel(&self.tx))
        {
            runs.remove(&self.run_id);
        }
    }
}

/// RAII guard tracking active paste-and-restore transactions so Spotlight never reads back
/// its own transient prompt text during the 300-480ms clipboard restore window (#41 Med#7).
struct PasteInFlightGuard {
    state: Arc<AppState>,
}

impl PasteInFlightGuard {
    fn acquire(state: Arc<AppState>) -> Self {
        state.paste_in_flight.fetch_add(1, Ordering::AcqRel);
        Self { state }
    }
}

impl Drop for PasteInFlightGuard {
    fn drop(&mut self) {
        self.state.paste_in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Immutable single-copy in-memory snapshot of all vault assets, pre-resolved UI summaries,
/// and O(1) ID indices (eliminates duplicate `Vec<PromptDoc>` memory overhead).
#[derive(Debug)]
struct VaultSnapshot {
    summaries: Vec<AssetSummary>,
    by_id: HashMap<String, usize>,
    by_id_lower: HashMap<String, usize>,
}

impl VaultSnapshot {
    fn from_docs(mut docs: Vec<PromptDoc>) -> Self {
        docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
        let mut summaries = Vec::with_capacity(docs.len());
        let mut by_id = HashMap::with_capacity(docs.len());
        let mut by_id_lower = HashMap::with_capacity(docs.len());

        for (idx, doc) in docs.into_iter().enumerate() {
            let resolved_variables =
                resolve_variable_specs(&doc).unwrap_or_else(|_| doc.frontmatter.variables.clone());
            by_id.insert(doc.frontmatter.id.clone(), idx);
            by_id_lower.insert(doc.frontmatter.id.to_ascii_lowercase(), idx);
            summaries.push(AssetSummary {
                doc,
                resolved_variables,
            });
        }

        Self {
            summaries,
            by_id,
            by_id_lower,
        }
    }

    fn rebuild_indices(summaries: Vec<AssetSummary>) -> Self {
        let mut by_id = HashMap::with_capacity(summaries.len());
        let mut by_id_lower = HashMap::with_capacity(summaries.len());
        for (idx, summary) in summaries.iter().enumerate() {
            by_id.insert(summary.doc.frontmatter.id.clone(), idx);
            by_id_lower.insert(summary.doc.frontmatter.id.to_ascii_lowercase(), idx);
        }
        Self {
            summaries,
            by_id,
            by_id_lower,
        }
    }

    /// Incrementally upserts a single document: invokes `resolve_variable_specs` ONLY for `doc`
    /// (O(1) template parse instead of re-parsing all N documents on every save).
    fn with_upserted(&self, doc: PromptDoc) -> Self {
        let resolved_variables =
            resolve_variable_specs(&doc).unwrap_or_else(|_| doc.frontmatter.variables.clone());
        let next_summary = AssetSummary {
            doc,
            resolved_variables,
        };
        let mut summaries = self.summaries.clone();
        if let Some(&idx) = self.by_id.get(&next_summary.doc.frontmatter.id) {
            summaries[idx] = next_summary;
        } else {
            let pos = summaries
                .binary_search_by(|s| s.doc.frontmatter.id.cmp(&next_summary.doc.frontmatter.id))
                .unwrap_or_else(|p| p);
            summaries.insert(pos, next_summary);
        }
        Self::rebuild_indices(summaries)
    }

    /// Incrementally removes a single document with ZERO template parsing.
    fn with_removed(&self, id: &str) -> Self {
        let summaries: Vec<AssetSummary> = self
            .summaries
            .iter()
            .filter(|s| s.doc.frontmatter.id != id)
            .cloned()
            .collect();
        Self::rebuild_indices(summaries)
    }

    #[inline]
    fn get(&self, id: &str) -> Option<&PromptDoc> {
        self.by_id.get(id).map(|&idx| &self.summaries[idx].doc)
    }

    #[inline]
    fn get_ci(&self, id: &str) -> Option<&PromptDoc> {
        self.by_id_lower
            .get(&id.to_ascii_lowercase())
            .map(|&idx| &self.summaries[idx].doc)
    }
}

fn normalize_watch_path(path: &Path) -> PathBuf {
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

fn is_starter_seeded(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT value FROM kv_meta WHERE key = ?1",
        params![KV_STARTER_SEEDED_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .is_some_and(|v| v == "1")
}

fn mark_starter_seeded(conn: &Connection) {
    if let Err(err) = conn.execute(
        "INSERT OR REPLACE INTO kv_meta (key, value) VALUES (?1, '1')",
        params![KV_STARTER_SEEDED_KEY],
    ) {
        tracing::warn!("Failed to persist `{KV_STARTER_SEEDED_KEY}` in kv_meta: {err}");
    }
}

/// Resolves the `.git` metadata directory for `repo_path` (supporting subdirectories and
/// worktree/submodule `.git` pointer files).
fn resolve_git_dir(repo_path: &Path) -> Option<PathBuf> {
    let mut cur = repo_path.to_path_buf();
    for _ in 0..16 {
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git);
        }
        if dot_git.is_file()
            && let Ok(raw) = fs::read_to_string(&dot_git)
            && let Some(line) = raw.lines().next()
            && let Some(rest) = line.trim().strip_prefix("gitdir:")
        {
            let target = PathBuf::from(rest.trim());
            return Some(if target.is_absolute() {
                target
            } else {
                cur.join(target)
            });
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

fn read_git_state_mtimes(repo_path: &Path) -> (Option<SystemTime>, Option<SystemTime>) {
    let Some(git_dir) = resolve_git_dir(repo_path) else {
        return (None, None);
    };
    let head_mtime = fs::metadata(git_dir.join("HEAD"))
        .ok()
        .and_then(|m| m.modified().ok());
    let index_mtime = fs::metadata(git_dir.join("index"))
        .ok()
        .and_then(|m| m.modified().ok());
    (head_mtime, index_mtime)
}

/// Verifies `repo_path` is an actual Git working tree (rejecting plain non-Git directories
/// such as `~/Desktop` with a clear error instead of returning `branch = "unknown"`, #41 High#3).
fn verify_git_repository(repo_path: &Path) -> Result<(), String> {
    if !repo_path.is_dir() {
        return Err(format!(
            "Git repository directory does not exist: {}",
            repo_path.display()
        ));
    }
    let mut cmd = Command::new("git");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .args(["-c", "core.fsmonitor=false", "-c", "core.pager=cat", "-C"])
        .arg(repo_path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "Failed to invoke `git` while inspecting `{}`: {e}",
                repo_path.display()
            )
        })?;

    let is_work_tree =
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "true";
    if !is_work_tree {
        return Err(format!(
            "Directory is not a Git repository: {}",
            repo_path.display()
        ));
    }
    Ok(())
}

/// Resident desktop backend state shared across all Tauri commands, background `VaultWatcher`,
/// and global shortcut callbacks.
///
/// Strict lock acquisition order: `vault_write_lock` -> `db` -> `search` -> `snapshot`.
/// Leaf locks (`self_writes`, `foreground_window`, `provider_key_cache`, `git_cache`,
/// `active_llm_runs`, `hotkey_status`) never nest any other lock and are never held across `.await`.
struct AppState {
    vault_dir: PathBuf,
    vault_write_lock: Mutex<()>,
    snapshot: RwLock<Arc<VaultSnapshot>>,
    search: RwLock<SearchEngine>,
    db: Mutex<Connection>,
    self_writes: Mutex<SelfWriteFilter>,
    foreground_window: Mutex<Option<ForegroundWindowInfo>>,
    provider_key_cache: RwLock<HashMap<&'static str, bool>>,
    git_cache: Mutex<HashMap<String, CachedGitContext>>,
    active_llm_runs: Mutex<HashMap<String, watch::Sender<bool>>>,
    hotkey_status: Mutex<(bool, Option<String>)>,
    paste_in_flight: AtomicUsize,
}

impl AppState {
    /// Initializes desktop state with synchronous FTS5 index sync (used by unit tests).
    #[cfg_attr(not(test), allow(dead_code))]
    fn from_vault_dir(vault_dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::from_vault_dir_impl(vault_dir, false)
    }

    /// Initializes desktop state for millisecond cold-start Spotlight first paint (#41 Opt#3):
    /// loads the in-memory hot index via `SearchEngine::from_docs` immediately and defers
    /// SQLite FTS5 `sync_index` + `JIEBA` warmup to a background thread.
    fn from_vault_dir_deferred(vault_dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::from_vault_dir_impl(vault_dir, true)
    }

    fn from_vault_dir_impl(vault_dir: PathBuf, defer_index: bool) -> Result<Arc<Self>, String> {
        platform::ensure_private_dir(&vault_dir).map_err(|e| {
            format!(
                "failed to create private vault dir `{}`: {e}",
                vault_dir.display()
            )
        })?;
        let meta_dir = vault_dir.join(".inkant");
        platform::ensure_private_dir(&meta_dir).map_err(|e| {
            format!(
                "failed to create private vault cache dir `{}`: {e}",
                meta_dir.display()
            )
        })?;

        let db_path = meta_dir.join("cache.db");
        let mut conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
        let seeded_before = is_starter_seeded(&conn);

        let mut docs = load_vault(&vault_dir).map_err(|e| e.to_string())?;
        if docs.is_empty() && !seeded_before {
            if let Err(err) = seed_starter_vault(&vault_dir) {
                tracing::warn!("Failed to seed initial starter vault: {err}");
            } else {
                docs = load_vault(&vault_dir).unwrap_or_default();
                mark_starter_seeded(&conn);
            }
        } else if !docs.is_empty() && !seeded_before {
            // Existing vault already has user assets: mark seeded so deleting all cards later
            // never unexpectedly resurrects the 12 starter cards on next restart (#41 Med#2).
            mark_starter_seeded(&conn);
        }

        let search = if defer_index {
            SearchEngine::from_docs(&docs)
        } else {
            let mut engine = SearchEngine::default();
            // Incremental hash-diffed sync at startup (never wipes unchanged FTS5 rows).
            engine
                .sync_index(&mut conn, &docs)
                .map_err(|e| e.to_string())?;
            engine
        };

        let snapshot = Arc::new(VaultSnapshot::from_docs(docs));
        Ok(Arc::new(Self {
            vault_dir,
            vault_write_lock: Mutex::new(()),
            snapshot: RwLock::new(snapshot),
            search: RwLock::new(search),
            db: Mutex::new(conn),
            self_writes: Mutex::new(SelfWriteFilter::default()),
            foreground_window: Mutex::new(None),
            provider_key_cache: RwLock::new(HashMap::new()),
            git_cache: Mutex::new(HashMap::new()),
            active_llm_runs: Mutex::new(HashMap::new()),
            hotkey_status: Mutex::new((false, None)),
            paste_in_flight: AtomicUsize::new(0),
        }))
    }

    /// Runs the deferred initial FTS5 `sync_index` and warms up the `JIEBA` dictionary on a
    /// background thread so the very first Spotlight keystroke has zero 200-350ms stall (#41 Opt#3).
    fn run_background_warmup(&self) -> Result<usize, String> {
        let count = self.sync_from_disk()?;
        // Ensure `JIEBA` is initialized even on warm starts where 0 documents changed.
        let _ = tokenize_for_fts5_fast("inkant 墨咒 搜索预热");
        Ok(count)
    }

    fn snapshot(&self) -> Arc<VaultSnapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn set_hotkey_status(&self, registered: bool, error: Option<String>) {
        *self.hotkey_status.lock().unwrap_or_else(|e| e.into_inner()) = (registered, error);
    }

    fn get_hotkey_status(&self) -> (bool, Option<String>) {
        self.hotkey_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Registers a new cancellable LLM run under leaf lock `active_llm_runs` with an RAII
    /// Drop guard preventing leaks on completion, error, or future cancellation.
    fn register_llm_run(
        self: &Arc<Self>,
        run_id: String,
    ) -> (watch::Receiver<bool>, ActiveRunGuard) {
        let (tx, rx) = watch::channel(false);
        {
            let mut runs = self
                .active_llm_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = runs.insert(run_id.clone(), tx.clone()) {
                let _ = prev.send(true);
            }
        }
        (
            rx,
            ActiveRunGuard {
                state: Arc::clone(self),
                run_id,
                tx,
            },
        )
    }

    /// Signals cancellation for an active LLM run (`true` if found, `false` otherwise).
    fn cancel_llm_run(&self, run_id: &str) -> bool {
        let runs = self
            .active_llm_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = runs.get(run_id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
    }

    /// Returns cached `(branch, diff)` for `repo_path` when within 1.5s TTL and `.git/HEAD` +
    /// `.git/index` mtimes match; otherwise spawns `git` outside the lock and refreshes cache (#41 Opt#4).
    fn get_git_context_cached(&self, repo_path: &Path) -> (String, String) {
        let key = normalize_watch_path(repo_path)
            .to_string_lossy()
            .into_owned();
        let (head_mtime, index_mtime) = read_git_state_mtimes(repo_path);

        {
            let cache = self.git_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = cache.get(&key)
                && entry.cached_at.elapsed() < GIT_CACHE_TTL
                && entry.head_mtime == head_mtime
                && entry.index_mtime == index_mtime
            {
                return (entry.branch.clone(), entry.diff.clone());
            }
        }

        let (branch, diff) = read_pinned_git_context(repo_path);
        self.store_git_cache_entry(key, branch.clone(), diff.clone(), head_mtime, index_mtime);
        (branch, diff)
    }

    /// Validates `repo_path` is a real Git repository, reads fresh `(branch, diff)`, and populates
    /// `git_cache` so subsequent live-preview keystrokes hit memory with zero `git` spawns.
    fn refresh_git_context(&self, repo_path: &Path) -> Result<(String, String), String> {
        verify_git_repository(repo_path)?;
        let key = normalize_watch_path(repo_path)
            .to_string_lossy()
            .into_owned();
        let (head_mtime, index_mtime) = read_git_state_mtimes(repo_path);
        let (branch, diff) = read_pinned_git_context(repo_path);
        self.store_git_cache_entry(key, branch.clone(), diff.clone(), head_mtime, index_mtime);
        Ok((branch, diff))
    }

    fn store_git_cache_entry(
        &self,
        key: String,
        branch: String,
        diff: String,
        head_mtime: Option<SystemTime>,
        index_mtime: Option<SystemTime>,
    ) {
        let mut cache = self.git_cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= GIT_CACHE_MAX_ENTRIES
            && !cache.contains_key(&key)
            && let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, v)| v.cached_at)
                .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest_key);
        }
        cache.insert(
            key,
            CachedGitContext {
                branch,
                diff,
                head_mtime,
                index_mtime,
                cached_at: Instant::now(),
            },
        );
    }

    /// Incrementally synchronizes SQLite, in-memory `SearchEngine`, and `VaultSnapshot`
    /// from disk while holding `vault_write_lock` (prevents watcher races against live saves).
    fn sync_from_disk(&self) -> Result<usize, String> {
        let _write_guard = self
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.sync_from_disk_locked()
    }

    /// Caller MUST hold `self.vault_write_lock`.
    fn sync_from_disk_locked(&self) -> Result<usize, String> {
        let docs = load_vault(&self.vault_dir).map_err(|e| e.to_string())?;
        let count = docs.len();
        {
            let mut conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut search = self.search.write().unwrap_or_else(|e| e.into_inner());
            search
                .sync_index(&mut conn, &docs)
                .map_err(|e| e.to_string())?;
        }
        let next_snap = Arc::new(VaultSnapshot::from_docs(docs));
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;
        Ok(count)
    }

    /// Creates missing parent directories FIRST (fixing `#41 Med#8` for new Skill/Rule/Pack dirs)
    /// and records the precomputed Blake3 hash in `self_writes` before atomic disk write so the
    /// zero-polling `VaultWatcher` thread never triggers a redundant self-write sync loop.
    fn write_tracked(&self, target: &Path, content: &str, hash: String) -> Result<String, String> {
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create parent directory `{}`: {e}",
                    parent.display()
                )
            })?;
        }

        let norm_target = normalize_watch_path(target);
        let parent_canonical = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| normalize_watch_path(&p).join(target.file_name().unwrap_or_default()));

        {
            let mut filter = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
            filter.record(norm_target.clone(), hash.clone());
            if let Some(ref canon) = parent_canonical
                && canon != &norm_target
            {
                filter.record(canon.clone(), hash.clone());
            }
        }

        let res = write_atomic_with_hash(target, content, hash).map_err(|e| e.to_string());
        if res.is_err() {
            let mut filter = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
            filter.remove(&norm_target);
            if let Some(ref canon) = parent_canonical {
                filter.remove(canon);
            }
        }
        res
    }

    fn has_external_watch_events(&self, events: &[VaultEvent]) -> bool {
        let filter_empty = {
            let mut guard = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
            guard.is_empty()
        };
        if filter_empty {
            return !events.is_empty();
        }
        for ev in events {
            match ev {
                VaultEvent::Rescan | VaultEvent::Removed(_) => return true,
                VaultEvent::Modified(path) => {
                    let Ok(bytes) = fs::read(path) else {
                        return true;
                    };
                    let hash = blake3::hash(&bytes).to_hex().to_string();
                    let norm = normalize_watch_path(path);
                    let canon = normalize_watch_path(
                        &fs::canonicalize(path).unwrap_or_else(|_| path.clone()),
                    );
                    let ignored = {
                        let mut guard = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
                        guard.should_ignore_any(&[&canon, &norm], &hash)
                    };
                    if !ignored {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn record_usage_internal(&self, asset_id: &str, chars_saved: u64) -> Result<(), String> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        record_asset_usage_with_chars(&conn, asset_id, chars_saved).map_err(|e| e.to_string())?;
        let mut search = self.search.write().unwrap_or_else(|e| e.into_inner());
        search.record_local_use(asset_id);
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct AppBootstrapInfo {
    pub version: &'static str,
    pub os: &'static str,
    pub default_hotkey: &'static str,
    pub vault_path: String,
    pub diagnostics: OsDiagnostics,
    pub hotkey_registered: bool,
    pub hotkey_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssetSummary {
    pub doc: PromptDoc,
    pub resolved_variables: Vec<VariableSpec>,
}

#[derive(Debug, Serialize)]
pub struct RenderResponse {
    pub rendered: String,
    pub exact_tokens: usize,
    pub fast_tokens: usize,
    pub resolved_includes: Vec<String>,
    pub sensitive_findings: Vec<SensitiveFinding>,
}

#[derive(Debug, Deserialize)]
pub struct SaveAssetPayload {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub kind: AssetKind,
    pub tags: Vec<String>,
    pub description: Option<String>,
    pub variables: Vec<VariableSpec>,
    pub body: String,
    #[serde(default)]
    pub pinned: bool,
    pub snapshot_label: Option<String>,
    #[serde(default)]
    pub star_snapshot: bool,
}

#[derive(Debug, Serialize)]
pub struct GitRepoPreview {
    pub repo_path: String,
    pub branch: String,
    pub diff_bytes: usize,
    pub diff_preview: String,
    pub diff: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PasteOutcome {
    pub pasted: bool,
    pub restore_outcome: RestoreOutcome,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelProfileStatus {
    pub profile: ModelProfile,
    pub has_api_key: bool,
}

/// Resolves the persistent user vault directory:
/// 1. Explicit `INKANT_VAULT_DIR` override (if set and non-empty)
/// 2. Tauri `app.path().app_data_dir()/vault`
/// 3. Persistent OS user data / home fallback (NEVER `std::env::temp_dir()`).
fn resolve_persistent_vault_dir(app: &AppHandle) -> PathBuf {
    if let Ok(explicit) = std::env::var("INKANT_VAULT_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(app_data) = app.path().app_data_dir() {
        return app_data.join("vault");
    }
    resolve_persistent_vault_fallback()
}

/// Persistent non-temp fallback vault location used only if Tauri `app_data_dir()` fails.
fn resolve_persistent_vault_fallback() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("dev.inkant.app").join("vault");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("inkant").join("vault");
        }
    }
    if let Some(home) = user_home_dir() {
        return home.join(".inkant").join("vault");
    }
    PathBuf::from(".inkant-vault")
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Expands a leading `~/` or `~\` to the user's home directory while strictly rejecting:
/// - Empty strings or NUL bytes
/// - Windows UNC / verbatim / device namespace paths (`\\server\share`, `//server/share`, `\\.\...`, `\\?\...`)
/// - Drive-relative Windows paths without root separator (`C:foo`)
/// - Non-drive colons (NTFS Alternate Data Streams such as `AGENTS.md:evil`)
/// - Parent directory traversal (`..`).
fn expand_user_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Path must not be empty".to_string());
    }
    if trimmed.contains('\0') {
        return Err("Path must not contain NUL bytes".to_string());
    }
    if trimmed.starts_with(r"\\") || trimmed.starts_with("//") {
        return Err("UNC, verbatim, and device namespace paths are forbidden".to_string());
    }

    // Check Windows drive prefix rules across all platforms so cross-platform tests enforce identical rules.
    let bytes = trimmed.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if has_drive_prefix {
        if !matches!(bytes.get(2), Some(b'\\' | b'/')) {
            return Err(
                "Drive-relative paths without root separator (e.g. `C:foo`) are forbidden"
                    .to_string(),
            );
        }
        if trimmed[2..].contains(':') {
            return Err(
                "Colon characters outside drive prefix (NTFS ADS) are forbidden".to_string(),
            );
        }
    } else if trimmed.contains(':') {
        return Err(
            "Colon characters in path (NTFS ADS / device prefix) are forbidden".to_string(),
        );
    }

    let expanded = if trimmed == "~" {
        user_home_dir().ok_or_else(|| "Unable to resolve user home directory".to_string())?
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let home =
            user_home_dir().ok_or_else(|| "Unable to resolve user home directory".to_string())?;
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };

    let mut comps = expanded.components().peekable();
    while let Some(comp) = comps.next() {
        match comp {
            Component::ParentDir => {
                return Err(
                    "Parent directory traversal (`..`) is forbidden in target path".to_string(),
                );
            }
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                match prefix.kind() {
                    Prefix::Disk(_) => {
                        if !matches!(comps.peek(), Some(Component::RootDir)) {
                            return Err("Drive-relative Windows path is forbidden".to_string());
                        }
                    }
                    Prefix::UNC(_, _)
                    | Prefix::VerbatimUNC(_, _)
                    | Prefix::DeviceNS(_)
                    | Prefix::Verbatim(_)
                    | Prefix::VerbatimDisk(_) => {
                        return Err(
                            "UNC, verbatim, or device namespace path is forbidden".to_string()
                        );
                    }
                }
            }
            _ => {}
        }
    }
    Ok(expanded)
}

/// Validates that `dest_file` targets a recognized AI IDE rule filename
/// (preventing arbitrary overwrite of shell rc files, `.git/hooks`, executables, `.mdc` empty
/// stems, or Windows reserved names like `CON.mdc`).
fn is_allowed_rule_filename(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if is_windows_reserved_name(name) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "agents.md"
            | "claude.md"
            | "gemini.md"
            | "rules.md"
            | "copilot-instructions.md"
            | ".cursorrules"
            | ".windsurfrules"
            | ".clinerules"
    ) {
        return true;
    }
    if let Some(stem) = lower.strip_suffix(".mdc") {
        return !stem.is_empty()
            && !stem.starts_with('.')
            && !is_windows_reserved_name(stem)
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    }
    false
}

/// Verifies no existing ancestor directory of `target` is a symbolic link so writes cannot be
/// redirected outside the intended destination via a symlinked parent directory.
fn verify_no_symlink_ancestors(target: &Path) -> Result<(), String> {
    let mut cur = PathBuf::new();
    let parent = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => return Ok(()),
    };
    for comp in parent.components() {
        cur.push(comp);
        if matches!(
            comp,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "Refusing to write through symlinked parent directory `{}`",
                cur.display()
            ));
        }
    }
    Ok(())
}

fn canonical_asset_path(vault: &Path, id: &str, kind: AssetKind) -> PathBuf {
    match kind {
        AssetKind::Skill => vault.join("skills").join(id).join("SKILL.md"),
        AssetKind::Rule => vault.join("rules").join(format!("{id}.md")),
        AssetKind::Prompt | AssetKind::Persona => vault.join(format!("{id}.md")),
    }
}

/// Returns `true` if `doc_path` lives under `<vault>/packs/` (community-installed pack).
fn is_community_pack_doc(vault_dir: &Path, doc_path: &Path) -> bool {
    let rel = doc_path.strip_prefix(vault_dir).unwrap_or(doc_path);
    matches!(
        rel.components().next(),
        Some(Component::Normal(first)) if first.eq_ignore_ascii_case("packs")
    )
}

/// Detects `{{file:...}}` (with optional inner whitespace) inside a community pack body.
fn contains_file_injection_token(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("{{") {
        let after = &rest[pos + 2..];
        let trimmed = after.trim_start();
        if trimmed.starts_with("file:") {
            return true;
        }
        rest = after;
    }
    false
}

/// Verifies `candidate` is a regular non-symlink file strictly contained inside `vault_dir`.
fn verify_file_inside_vault(vault_dir: &Path, candidate: &Path) -> Result<PathBuf, String> {
    let canon_vault = fs::canonicalize(vault_dir)
        .map_err(|e| format!("failed to canonicalize vault dir: {e}"))?;
    let meta = fs::symlink_metadata(candidate)
        .map_err(|e| format!("failed to inspect target file: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("Refusing to operate on symlink inside vault".to_string());
    }
    if !meta.file_type().is_file() {
        return Err("Target path is not a regular file".to_string());
    }
    let canon_file = fs::canonicalize(candidate)
        .map_err(|e| format!("failed to canonicalize target file: {e}"))?;
    if !canon_file.starts_with(&canon_vault) {
        return Err("Target path escapes vault directory".to_string());
    }
    Ok(canon_file)
}

/// Core `save_asset` implementation:
/// - Serialized by `vault_write_lock` against watcher syncs & concurrent saves
/// - Validates `payload.id` via `validate_asset_id` and blocks case-insensitive collisions
/// - Reuses existing file path when `kind` is unchanged and migrates + deletes old file on change
/// - Writes atomically with `SelfWriteFilter` tracking
/// - Records pre-edit baseline snapshot if none existed yet (#41 High#6), then records new body snapshot
/// - Incrementally upserts SQLite/SearchEngine and builds new `VaultSnapshot` OUTSIDE `snapshot.write()`.
fn save_asset_in_state(state: &AppState, payload: SaveAssetPayload) -> Result<PromptDoc, String> {
    validate_asset_id(&payload.id).map_err(|e| e.to_string())?;
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let old_snap = state.snapshot();
    let (dest, old_path_to_remove, existing_baseline) =
        if let Some(existing) = old_snap.get_ci(&payload.id) {
            if existing.frontmatter.id != payload.id {
                return Err(format!(
                    "Asset ID `{}` collides with existing asset `{}` (case-insensitive)",
                    payload.id, existing.frontmatter.id
                ));
            }
            let baseline = Some(existing.body.clone());
            if existing.frontmatter.kind == payload.kind {
                (existing.path.clone(), None, baseline)
            } else {
                let migrated = canonical_asset_path(&state.vault_dir, &payload.id, payload.kind);
                let old = if existing.path != migrated {
                    Some((existing.path.clone(), existing.frontmatter.kind))
                } else {
                    None
                };
                (migrated, old, baseline)
            }
        } else {
            (
                canonical_asset_path(&state.vault_dir, &payload.id, payload.kind),
                None,
                None,
            )
        };

    let mut doc = PromptDoc {
        frontmatter: AssetFrontmatter {
            id: payload.id.clone(),
            title: payload.title,
            alias: payload.alias,
            kind: payload.kind,
            tags: payload.tags,
            description: payload.description,
            variables: payload.variables,
            pinned: payload.pinned,
        },
        body: payload.body,
        path: dest.clone(),
        content_hash: String::new(),
    };
    let md = doc.to_markdown().map_err(|e| e.to_string())?;
    let hash = blake3::hash(md.as_bytes()).to_hex().to_string();
    doc.content_hash = state.write_tracked(&dest, &md, hash)?;

    if let Some((old_path, old_kind)) = old_path_to_remove
        && old_path.exists()
        && let Ok(safe_old) = verify_file_inside_vault(&state.vault_dir, &old_path)
    {
        let _ = fs::remove_file(&safe_old);
        if old_kind == AssetKind::Skill
            && let Some(parent) = safe_old.parent()
        {
            let _ = fs::remove_dir(parent);
        }
    }

    // Persistent WAL snapshot + incremental O(1) upsert into SQLite & SearchEngine.
    {
        let mut conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        mark_starter_seeded(&conn);
        // Preserve the original pre-edit body as a baseline snapshot on first edit of
        // starter/imported cards so Time-Machine can always roll back to the untouched version (#41 High#6).
        if let Some(ref baseline_body) = existing_baseline {
            let has_history = list_snapshots(&conn, &doc.frontmatter.id)
                .map(|snaps| !snaps.is_empty())
                .unwrap_or(false);
            if !has_history
                && let Err(err) = record_snapshot(
                    &conn,
                    &doc.frontmatter.id,
                    baseline_body,
                    Some("首次修改前原版"),
                )
            {
                tracing::warn!(
                    "Failed to record baseline snapshot for `{}`: {err}",
                    doc.frontmatter.id
                );
            }
        }
        if payload.star_snapshot {
            let label = payload.snapshot_label.as_deref().unwrap_or("里程碑");
            if let Err(err) =
                record_milestone_snapshot(&conn, &doc.frontmatter.id, &doc.body, label)
            {
                tracing::warn!(
                    "Failed to record milestone snapshot for `{}`: {err}",
                    doc.frontmatter.id
                );
            }
        } else if let Err(err) = record_snapshot(
            &conn,
            &doc.frontmatter.id,
            &doc.body,
            payload.snapshot_label.as_deref(),
        ) {
            tracing::warn!(
                "Failed to record snapshot for `{}`: {err}",
                doc.frontmatter.id
            );
        }
        let mut search = state.search.write().unwrap_or_else(|e| e.into_inner());
        search
            .upsert_doc(&mut conn, &doc)
            .map_err(|e| e.to_string())?;
    }

    // Build updated snapshot (O(1) single-doc variable parse) OUTSIDE `snapshot.write()`, then swap Arc.
    let next_snap = Arc::new(old_snap.with_upserted(doc.clone()));
    *state.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;

    Ok(doc)
}

/// Atomically toggles `frontmatter.pinned` on disk, SQLite, `SearchEngine`, and `VaultSnapshot`
/// under `vault_write_lock` (`#39 P0-3`).
fn toggle_asset_pin_in_state(
    state: &AppState,
    id: &str,
    pinned: bool,
) -> Result<PromptDoc, String> {
    validate_asset_id(id).map_err(|e| e.to_string())?;
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let old_snap = state.snapshot();
    let mut doc = old_snap
        .get(id)
        .cloned()
        .ok_or_else(|| format!("Asset `{id}` not found"))?;

    if doc.path.exists() || fs::symlink_metadata(&doc.path).is_ok() {
        verify_file_inside_vault(&state.vault_dir, &doc.path)?;
    }

    doc.frontmatter.pinned = pinned;
    let md = doc.to_markdown().map_err(|e| e.to_string())?;
    let hash = blake3::hash(md.as_bytes()).to_hex().to_string();
    doc.content_hash = state.write_tracked(&doc.path, &md, hash)?;

    {
        let mut conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut search = state.search.write().unwrap_or_else(|e| e.into_inner());
        search
            .upsert_doc(&mut conn, &doc)
            .map_err(|e| e.to_string())?;
    }

    let next_snap = Arc::new(old_snap.with_upserted(doc.clone()));
    *state.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;
    Ok(doc)
}

/// Core `delete_asset` implementation with `vault_write_lock` serialization, strict vault
/// containment & symlink escape checks, orphan snapshot cleanup (#41 Med#2), and O(1) snapshot removal.
fn delete_asset_in_state(state: &AppState, id: &str) -> Result<(), String> {
    validate_asset_id(id).map_err(|e| e.to_string())?;
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let old_snap = state.snapshot();
    let (target_path, kind) = {
        let doc = old_snap
            .get(id)
            .ok_or_else(|| format!("Asset `{id}` not found"))?;
        (doc.path.clone(), doc.frontmatter.kind)
    };

    if target_path.exists() || fs::symlink_metadata(&target_path).is_ok() {
        let safe_file = verify_file_inside_vault(&state.vault_dir, &target_path)?;
        fs::remove_file(&safe_file).map_err(|e| format!("failed to delete asset file: {e}"))?;
        if kind == AssetKind::Skill
            && let Some(parent) = safe_file.parent()
        {
            let _ = fs::remove_dir(parent);
        }
    }

    {
        let mut conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = conn.execute("DELETE FROM snapshots WHERE asset_id = ?1", params![id]) {
            tracing::warn!("Failed to purge snapshots for deleted asset `{id}`: {err}");
        }
        let mut search = state.search.write().unwrap_or_else(|e| e.into_inner());
        search
            .remove_doc(&mut conn, id)
            .map_err(|e| e.to_string())?;
    }

    // Build updated snapshot (0 MiniJinja parses) OUTSIDE `snapshot.write()`, then swap Arc.
    let next_snap = Arc::new(old_snap.with_removed(id));
    *state.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;

    Ok(())
}

/// Checks whether `body` or any transitively `@include(slug)`'d asset references `git.` or `git[`.
fn template_tree_references_git(root_id: &str, body: &str, snap: &VaultSnapshot) -> bool {
    fn visit(
        source: &str,
        snap: &VaultSnapshot,
        visited: &mut HashSet<String>,
        depth: usize,
    ) -> bool {
        if source.contains("git.") || source.contains("git[") {
            return true;
        }
        if depth >= 16 || !source.contains("@include(") {
            return false;
        }
        let mut rest = source;
        while let Some(pos) = rest.find("@include(") {
            let after = &rest[pos + 9..];
            if let Some(close) = after.find(')') {
                let slug = after[..close].trim();
                if !slug.is_empty()
                    && visited.insert(slug.to_string())
                    && let Some(doc) = snap.get(slug)
                    && visit(&doc.body, snap, visited, depth + 1)
                {
                    return true;
                }
                rest = &after[close + 1..];
            } else {
                break;
            }
        }
        false
    }

    let mut visited = HashSet::new();
    visited.insert(root_id.to_string());
    visit(body, snap, &mut visited, 0)
}

fn pick_non_colliding_var(base: &str, vars: &HashMap<String, String>, body: &str) -> String {
    if !vars.contains_key(base) && !body.contains(base) {
        return base.to_string();
    }
    for n in 1usize.. {
        let candidate = format!("{base}_{n}");
        if !vars.contains_key(&candidate) && !body.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Core `render_prompt` implementation using in-memory `VaultSnapshot`, 1.5s TTL Git cache,
/// and `render_fast`:
/// - Lazy + cached Git execution ONLY when the expanded template references `git.*` (#41 Opt#4)
/// - Injects cached Git strings via SSTI-safe Jinja variables + single-line `{% set git = ... %}`
///   so `render_fast` spawns ZERO `git` subprocesses on keystroke cache hits
/// - Community pack cards (living under `vault/packs/`) receive `base_dir: None` so they
///   can NEVER read local files via `{{file:...}}`.
fn render_prompt_in_state(
    state: &AppState,
    id: &str,
    body: &str,
    mut variables: HashMap<String, String>,
    clipboard: Option<String>,
    pinned_git_repo: Option<String>,
    readable_url_text: Option<String>,
) -> Result<RenderResponse, String> {
    let snap = state.snapshot();
    let is_pack_asset = snap
        .get(id)
        .is_some_and(|doc| is_community_pack_doc(&state.vault_dir, &doc.path));

    let effective_body: std::borrow::Cow<'_, str> = if let Some(raw_repo) =
        pinned_git_repo.as_deref().filter(|s| !s.trim().is_empty())
        && template_tree_references_git(id, body, &snap)
        && let Ok(repo_path) = expand_user_path(raw_repo)
        && repo_path.is_dir()
    {
        let (git_branch, git_diff) = state.get_git_context_cached(&repo_path);
        let branch_key = pick_non_colliding_var("__inkant_git_branch", &variables, body);
        let diff_key = pick_non_colliding_var("__inkant_git_diff", &variables, body);
        variables.insert(branch_key.clone(), git_branch);
        variables.insert(diff_key.clone(), git_diff);
        std::borrow::Cow::Owned(format!(
            "{{% set git = {{\"branch\": {branch_key}, \"diff\": {diff_key}}} %}}{body}"
        ))
    } else {
        std::borrow::Cow::Borrowed(body)
    };

    let ctx = RenderContext {
        variables,
        clipboard,
        pinned_git_repo: None,
        readable_url_text,
        base_dir: if is_pack_asset {
            None
        } else {
            Some(state.vault_dir.clone())
        },
    };
    let out = render_fast(id, effective_body.as_ref(), &ctx, &|slug| {
        snap.get(slug).map(|d| d.body.clone())
    })
    .map_err(|e| e.to_string())?;

    let sensitive_findings = scan_sensitive_data(&out.text);
    let display_tokens = if out.exact_tokens > 0 {
        out.exact_tokens
    } else {
        out.fast_tokens
    };
    Ok(RenderResponse {
        rendered: out.text,
        exact_tokens: display_tokens,
        fast_tokens: out.fast_tokens,
        resolved_includes: out.resolved_includes,
        sensitive_findings,
    })
}

/// Evaluates static template health (`@include` graph, Jinja syntax, variable hygiene),
/// privacy findings, 0-100 quality score, and 5-model input cost radar in `<1ms` with zero disk I/O.
fn lint_prompt_health_in_state(
    state: &AppState,
    id: &str,
    body: &str,
    variables: &[VariableSpec],
) -> PromptHealthReport {
    let snap = state.snapshot();
    let tmpl = inspect_template_health(id, body, variables, &|slug| {
        snap.get(slug).map(|d| d.body.clone())
    });
    let sensitive = scan_sensitive_data(body);
    evaluate_prompt_health(body, &tmpl, &sensitive)
}

fn get_vault_stats_in_state(state: &AppState) -> Result<VaultStats, String> {
    let snap = state.snapshot();
    let docs: Vec<PromptDoc> = snap.summaries.iter().map(|s| s.doc.clone()).collect();
    let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
    query_vault_stats(&conn, &docs, 10).map_err(|e| e.to_string())
}

fn reset_vault_stats_in_state(state: &AppState) -> Result<(), String> {
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let snap = state.snapshot();
    let docs: Vec<PromptDoc> = snap.summaries.iter().map(|s| s.doc.clone()).collect();
    {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        reset_usage_stats(&conn).map_err(|e| e.to_string())?;
        // Reset in-memory `HotEntry.use_count` / `last_used_at` immediately so `frequent_only`
        // and frecency ranking reflect the reset without waiting for a restart.
        let mut search = state.search.write().unwrap_or_else(|e| e.into_inner());
        *search = SearchEngine::from_docs(&docs);
    }
    Ok(())
}

fn export_vault_backup_in_state(state: &AppState) -> Result<String, String> {
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let backup = export_vault_backup(&state.vault_dir, Some(&conn)).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())
}

fn import_vault_backup_in_state(
    state: &AppState,
    json_payload: &str,
    conflict: &str,
) -> Result<BackupRestoreReport, String> {
    let policy = ConflictPolicy::parse_str(conflict).map_err(|e| e.to_string())?;
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let report = {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let rep = restore_vault_backup(json_payload, &state.vault_dir, Some(&conn), policy)
            .map_err(|e| e.to_string())?;
        if rep.imported > 0 {
            mark_starter_seeded(&conn);
        }
        rep
    };
    let _ = state.sync_from_disk_locked()?;
    Ok(report)
}

fn export_skill_in_state(state: &AppState, id: &str, target_dir: &str) -> Result<String, String> {
    validate_asset_id(id).map_err(|e| e.to_string())?;
    let resolved_dir = expand_user_path(target_dir)?;
    verify_no_symlink_ancestors(&resolved_dir.join("SKILL.md"))?;
    let doc = {
        let snap = state.snapshot();
        snap.get(id)
            .cloned()
            .ok_or_else(|| format!("Skill `{id}` not found"))?
    };
    let dest = export_skill_one_way(&doc, &resolved_dir).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().into_owned())
}

fn export_rules_in_state(
    state: &AppState,
    ids: &[String],
    dest_file: &str,
) -> Result<String, String> {
    if ids.is_empty() {
        return Err("Select at least one rule asset to export".to_string());
    }
    for id in ids {
        validate_asset_id(id).map_err(|e| e.to_string())?;
    }
    let trimmed = dest_file.trim();
    if trimmed.ends_with('/') || trimmed.ends_with('\\') {
        return Err(
            "Destination must be a rule file path (e.g. AGENTS.md or .cursorrules), not a directory"
                .to_string(),
        );
    }
    let resolved_file = expand_user_path(trimmed)?;
    if !is_allowed_rule_filename(&resolved_file) {
        return Err(format!(
            "Unsupported rule export filename `{}` (allowed: AGENTS.md, CLAUDE.md, GEMINI.md, RULES.md, copilot-instructions.md, .cursorrules, .windsurfrules, .clinerules, <name>.mdc)",
            resolved_file.display()
        ));
    }
    verify_no_symlink_ancestors(&resolved_file)?;
    if let Ok(meta) = fs::symlink_metadata(&resolved_file) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to overwrite symlink destination".to_string());
        }
        if meta.file_type().is_dir() {
            return Err("Destination path is an existing directory".to_string());
        }
    }

    let snap = state.snapshot();
    let selected: Vec<&PromptDoc> = ids.iter().filter_map(|id| snap.get(id)).collect();
    if selected.is_empty() {
        return Err("None of the requested rule asset IDs were found in the vault".to_string());
    }

    let dest = export_rules_one_way(&selected, &resolved_file).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Strictly validates a GitHub `owner/repo` slug (or `https://github.com/owner/repo` URL).
fn parse_github_repo_slug(repo_slug: &str) -> Result<(String, String), String> {
    let cleaned = repo_slug
        .trim()
        .trim_start_matches("https://github.com/")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let Some((owner, repo)) = cleaned.split_once('/') else {
        return Err(
            "Expected GitHub repository as `owner/repo` or `https://github.com/owner/repo`"
                .to_string(),
        );
    };
    if repo.contains('/') {
        return Err("Repository slug must contain only `owner/repo`".to_string());
    }
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && !s.contains("..")
            && !s.starts_with('.')
            && !s.starts_with('-')
            && !s.ends_with('.')
            && !is_windows_reserved_name(s)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(repo) {
        return Err("Invalid GitHub repository owner or name".to_string());
    }
    Ok((owner.to_string(), repo.to_string()))
}

/// Validates a pack Markdown filename against path traversal, hidden files, NTFS ADS/drive
/// prefixes (`:`), control characters, and Windows reserved device names.
fn is_safe_pack_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 120 {
        return false;
    }
    if name.starts_with('.') {
        return false;
    }
    if !name.to_ascii_lowercase().ends_with(".md") || name.eq_ignore_ascii_case("README.md") {
        return false;
    }
    if name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
        || name.contains('\0')
        || name.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    if is_windows_reserved_name(name) {
        return false;
    }
    true
}

/// Validates an HTTP status code is strictly 2xx (unlike `reqwest::Response::error_for_status()`,
/// which returns `Ok` on 3xx redirects when `redirect::Policy::none()` is enabled).
fn check_http_success_status(status: reqwest::StatusCode, context: &str) -> Result<(), String> {
    if !status.is_success() {
        return Err(format!(
            "{context}: rejected non-2xx HTTP status {}",
            status.as_u16()
        ));
    }
    Ok(())
}

/// Validates a single GitHub Contents API entry:
/// - `entry["type"] == "file"`
/// - Safe Markdown filename (`is_safe_pack_filename`)
/// - `download_url` is strictly HTTPS on `raw.githubusercontent.com` with no credentials,
///   no `.`/`..` path segments, and case-insensitive `{owner}/{repo}` prefix matching (#41 Med#5).
fn validate_pack_entry(
    owner: &str,
    repo: &str,
    entry: &serde_json::Value,
) -> Option<(String, String)> {
    if entry["type"].as_str() != Some("file") {
        return None;
    }
    let name = entry["name"].as_str()?;
    if !is_safe_pack_filename(name) {
        return None;
    }
    let download_url = entry["download_url"].as_str()?;
    let parsed = url::Url::parse(download_url).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("raw.githubusercontent.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let segs: Vec<&str> = parsed.path_segments()?.collect();
    if segs.len() < 4 {
        return None;
    }
    if segs.iter().any(|&s| s.is_empty() || s == ".." || s == ".") {
        return None;
    }
    if !segs[0].eq_ignore_ascii_case(owner) || !segs[1].eq_ignore_ascii_case(repo) {
        return None;
    }
    Some((name.to_string(), download_url.to_string()))
}

/// Returns `true` when `doc_path` already belongs to the target `packs/{owner}-{repo}` folder
/// (case-insensitive) so reinstalling the same pack updates in-place without self-colliding (#41 Med#5).
fn is_doc_in_pack_folder(vault_dir: &Path, doc_path: &Path, pack_folder_name: &str) -> bool {
    let rel = doc_path.strip_prefix(vault_dir).unwrap_or(doc_path);
    let mut comps = rel.components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(packs)), Some(Component::Normal(folder)))
            if packs.eq_ignore_ascii_case("packs")
                && folder.eq_ignore_ascii_case(pack_folder_name)
    )
}

/// Collects lowercased IDs of all vault assets EXCEPT those belonging to `pack_folder_name`,
/// preventing a pack re-install from colliding with its own previous cards (#41 Med#5).
fn collect_used_ids_excluding_pack(
    vault_dir: &Path,
    snap: &VaultSnapshot,
    pack_folder_name: &str,
) -> HashSet<String> {
    snap.summaries
        .iter()
        .filter(|s| !is_doc_in_pack_folder(vault_dir, &s.doc.path, pack_folder_name))
        .map(|s| s.doc.frontmatter.id.to_ascii_lowercase())
        .collect()
}

/// Parses and validates a downloaded pack Markdown document, ensuring:
/// - Frontmatter `id` passes `validate_asset_id` and never collides with existing vault assets
/// - Body contains NO `{{file:...}}` local file injection directive.
fn sanitize_pack_doc(
    owner: &str,
    repo: &str,
    dest_path: &Path,
    raw_md: &str,
    used_ids: &mut HashSet<String>,
) -> Result<(PromptDoc, String), String> {
    let mut doc = PromptDoc::parse_markdown(dest_path, raw_md)
        .map_err(|e| format!("invalid pack file `{}`: {e}", dest_path.display()))?;
    validate_asset_id(&doc.frontmatter.id).map_err(|e| {
        format!(
            "unsafe asset ID in pack file `{}`: {e}",
            dest_path.display()
        )
    })?;
    if contains_file_injection_token(&doc.body) {
        return Err(format!(
            "community pack file `{}` contains forbidden `{{{{file:...}}}}` local file injection directive",
            dest_path.display()
        ));
    }

    let mut rewritten = false;
    if !used_ids.insert(doc.frontmatter.id.to_ascii_lowercase()) {
        // Deduplicate against existing vault or same-pack IDs deterministically while keeping <=64 chars.
        let mut prefix = String::new();
        for ch in format!("{owner}-{repo}").chars() {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                prefix.push(ch.to_ascii_lowercase());
            } else {
                prefix.push('-');
            }
            if prefix.len() >= 24 {
                break;
            }
        }
        let prefix = prefix.trim_matches('-');
        let digest =
            blake3::hash(format!("{owner}/{repo}\0{}\0{raw_md}", doc.frontmatter.id).as_bytes())
                .to_hex();
        let hash6 = &digest[..6];
        let base_id = &doc.frontmatter.id[..doc.frontmatter.id.len().min(28)];
        let candidate = if prefix.is_empty() {
            format!("pack-{base_id}-{hash6}")
        } else {
            format!("{prefix}-{base_id}-{hash6}")
        };
        let mut final_id = candidate.chars().take(64).collect::<String>();
        let mut counter = 2usize;
        while validate_asset_id(&final_id).is_err()
            || !used_ids.insert(final_id.to_ascii_lowercase())
        {
            let suffix = format!("-{counter}");
            let max_base = 64 - suffix.len();
            final_id = format!("{}{suffix}", &candidate[..candidate.len().min(max_base)]);
            counter += 1;
        }
        doc.frontmatter.id = final_id;
        rewritten = true;
    }

    let final_md = if rewritten {
        doc.to_markdown().map_err(|e| e.to_string())?
    } else {
        raw_md.to_string()
    };
    doc.content_hash = blake3::hash(final_md.as_bytes()).to_hex().to_string();
    Ok((doc, final_md))
}

/// Lists model profiles with cached key presence; transient OS keyring errors are logged
/// and NEVER permanently cached as `false`.
fn list_model_profiles_with_store<S: SecretStore>(
    store: &S,
    cache: &RwLock<HashMap<&'static str, bool>>,
) -> Vec<ModelProfileStatus> {
    let mut updates: Vec<(&'static str, bool)> = Vec::new();
    let result = default_model_profiles()
        .into_iter()
        .map(|profile| {
            let has_api_key = if !profile.provider.requires_api_key() {
                true
            } else {
                let account = profile.provider.keyring_account();
                let cached = cache
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(account)
                    .copied();
                match cached {
                    Some(v) => v,
                    None => match store.get_secret(account) {
                        Ok(secret_opt) => {
                            let present = secret_opt.is_some_and(|s| !s.trim().is_empty());
                            updates.push((account, present));
                            present
                        }
                        Err(err) => {
                            tracing::warn!(
                                "Transient OS keyring error reading `{account}` (not caching): {err}"
                            );
                            false
                        }
                    },
                }
            };
            ModelProfileStatus {
                profile,
                has_api_key,
            }
        })
        .collect();

    if !updates.is_empty() {
        let mut guard = cache.write().unwrap_or_else(|e| e.into_inner());
        for (account, present) in updates {
            guard.insert(account, present);
        }
    }
    result
}

fn save_provider_key_with_store<S: SecretStore>(
    store: &S,
    cache: &RwLock<HashMap<&'static str, bool>>,
    provider: ProviderKind,
    secret: &str,
) -> Result<(), String> {
    let account = provider.keyring_account();
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        store.delete_secret(account).map_err(|e| e.to_string())?;
        cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account, !provider.requires_api_key());
    } else {
        store
            .set_secret(account, trimmed)
            .map_err(|e| e.to_string())?;
        cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account, true);
    }
    Ok(())
}

fn validate_arena_model_ids(model_ids: Vec<String>) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for id in model_ids {
        if seen.insert(id.clone()) {
            unique.push(id);
        }
    }
    if unique.len() > MAX_ARENA_MODELS {
        return Err(format!(
            "Arena supports at most {MAX_ARENA_MODELS} concurrent models (requested {})",
            unique.len()
        ));
    }
    Ok(unique)
}

enum PreparedArenaSlot {
    Ready {
        index: usize,
        request: CompletionRequest,
    },
    Failed {
        index: usize,
        result: ArenaEntryResult,
    },
}

/// Resolves Arena model profiles & BYOK keys with strict per-model fault isolation:
/// a missing API key or OS keyring failure for one model produces an isolated error slot
/// without aborting sibling models in the same Arena run (#41 High#4).
fn prepare_arena_slots<S: SecretStore>(
    store: &S,
    model_ids: &[String],
    user_prompt: &str,
    system_prompt: Option<&str>,
) -> Vec<PreparedArenaSlot> {
    let all = default_model_profiles();
    let mut slots = Vec::with_capacity(model_ids.len());
    for (index, id) in model_ids.iter().enumerate() {
        let Some(profile) = all.iter().find(|m| m.id == *id).cloned() else {
            slots.push(PreparedArenaSlot::Failed {
                index,
                result: ArenaEntryResult {
                    model_id: id.clone(),
                    display_name: id.clone(),
                    ok: None,
                    error: Some(format!("Unknown model `{id}`")),
                },
            });
            continue;
        };

        let api_key = if profile.provider.requires_api_key() {
            match store.get_secret(profile.provider.keyring_account()) {
                Ok(Some(secret)) if !secret.trim().is_empty() => Some(secret),
                Ok(_) => {
                    slots.push(PreparedArenaSlot::Failed {
                        index,
                        result: ArenaEntryResult {
                            model_id: profile.id.clone(),
                            display_name: profile.display_name.clone(),
                            ok: None,
                            error: Some(format!(
                                "Provider not configured or missing API key: {}",
                                profile.display_name
                            )),
                        },
                    });
                    continue;
                }
                Err(err) => {
                    slots.push(PreparedArenaSlot::Failed {
                        index,
                        result: ArenaEntryResult {
                            model_id: profile.id.clone(),
                            display_name: profile.display_name.clone(),
                            ok: None,
                            error: Some(format!(
                                "Failed to read API key for {}: {err}",
                                profile.display_name
                            )),
                        },
                    });
                    continue;
                }
            }
        } else {
            None
        };

        slots.push(PreparedArenaSlot::Ready {
            index,
            request: CompletionRequest {
                model: profile,
                api_key,
                system_prompt: system_prompt.map(str::to_string),
                user_prompt: user_prompt.to_string(),
                temperature: Some(0.3),
            },
        });
    }
    slots
}

/// Zero-dependency RFC 4648 Base64 decoder with strict character/padding validation and
/// hard `max_bytes` cap (supports optional `data:...;base64,` URI prefixes and whitespace).
fn decode_base64_bounded(raw: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let trimmed = raw.trim();
    let payload = if trimmed.starts_with("data:")
        && let Some((header, rest)) = trimmed.split_once(',')
        && header.to_ascii_lowercase().contains(";base64")
    {
        rest
    } else {
        trimmed
    };

    let mut clean: Vec<u8> =
        Vec::with_capacity(payload.len().min(max_bytes.saturating_mul(4) / 3 + 4));
    let max_encoded = (max_bytes / 3 + 2).saturating_mul(4);
    for b in payload.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if clean.len() >= max_encoded {
            return Err(format!("Base64 payload exceeds {max_bytes} byte limit"));
        }
        clean.push(b);
    }

    if clean.is_empty() {
        return Ok(Vec::new());
    }
    if !clean.len().is_multiple_of(4) {
        return Err("Invalid Base64 payload length".to_string());
    }

    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };

    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let (chunks, _) = clean.as_chunks::<4>();
    let last_idx = chunks.len() - 1;
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx == last_idx;
        let a = val(chunk[0]).ok_or_else(|| "Invalid Base64 character".to_string())?;
        let b = val(chunk[1]).ok_or_else(|| "Invalid Base64 character".to_string())?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && !is_last {
            return Err("Invalid Base64 padding in non-final block".to_string());
        }
        if c_pad && !d_pad {
            return Err("Malformed Base64 padding".to_string());
        }

        out.push((a << 2) | (b >> 4));
        if !c_pad {
            let c = val(chunk[2]).ok_or_else(|| "Invalid Base64 character".to_string())?;
            out.push((b << 4) | (c >> 2));
            if !d_pad {
                let d = val(chunk[3]).ok_or_else(|| "Invalid Base64 character".to_string())?;
                out.push((c << 6) | d);
            }
        }
        if out.len() > max_bytes {
            return Err(format!("Decoded binary exceeds {max_bytes} byte limit"));
        }
    }
    Ok(out)
}

fn extension_for_mime(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => "png",
        "image/svg+xml" => "svg",
        "application/json" => "json",
        "text/markdown" => "md",
        "text/csv" => "csv",
        _ => "txt",
    }
}

/// Strictly validates and sanitizes a user/frontend-suggested export filename against traversal,
/// hidden files, NTFS ADS/drive prefixes, control chars, executable extensions, and Windows
/// reserved device names.
fn sanitize_export_filename(suggested_name: &str, mime: &str) -> Result<String, String> {
    let trimmed = suggested_name.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("Export filename must be between 1 and 128 characters".to_string());
    }
    if trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        || trimmed
            .chars()
            .any(|c| matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err(format!("Unsafe export filename `{trimmed}`"));
    }
    if is_windows_reserved_name(trimmed) {
        return Err(format!("Reserved export filename `{trimmed}`"));
    }

    let final_name = if let Some((stem, ext)) = trimmed.rsplit_once('.') {
        if stem.is_empty() || stem.ends_with([' ', '.']) || is_windows_reserved_name(stem) {
            return Err(format!("Invalid export filename stem `{trimmed}`"));
        }
        let ext_lower = ext.to_ascii_lowercase();
        if !matches!(
            ext_lower.as_str(),
            "png" | "svg" | "json" | "md" | "txt" | "csv"
        ) {
            return Err(format!(
                "Unsupported export file extension `.{ext_lower}` (allowed: png, svg, json, md, txt, csv)"
            ));
        }
        format!("{stem}.{ext_lower}")
    } else {
        format!("{trimmed}.{}", extension_for_mime(mime))
    };

    if is_windows_reserved_name(&final_name) {
        return Err(format!("Reserved export filename `{final_name}`"));
    }
    Ok(final_name)
}

/// Hidden fallback export directory outside `load_vault`/`VaultWatcher` recursive Markdown scans
/// so exported `.md` files are never re-ingested into the vault (#55 P1-2).
fn fallback_export_dir(vault_dir: &Path) -> PathBuf {
    vault_dir.join(".inkant").join("exports")
}

/// Writes already-validated bytes atomically (`create_new` collision avoidance) into `dest_dir`,
/// checking `verify_no_symlink_ancestors` BEFORE `fs::create_dir_all` so a symlinked directory
/// can never redirect subdirectory creation outside the intended path (#55 P1-2).
fn write_binary_bytes_to_dir(
    dest_dir: &Path,
    safe_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    verify_no_symlink_ancestors(&dest_dir.join(safe_name))?;
    if let Ok(meta) = fs::symlink_metadata(dest_dir) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Refusing to export into symlinked directory `{}`",
                dest_dir.display()
            ));
        }
        if !meta.file_type().is_dir() {
            return Err(format!(
                "Export destination `{}` is not a directory",
                dest_dir.display()
            ));
        }
    }

    fs::create_dir_all(dest_dir).map_err(|e| {
        format!(
            "failed to prepare export directory `{}`: {e}",
            dest_dir.display()
        )
    })?;
    verify_no_symlink_ancestors(&dest_dir.join(safe_name))?;

    let (stem, ext) = safe_name.rsplit_once('.').unwrap_or((safe_name, "bin"));
    for attempt in 0usize..1000 {
        let candidate_name = if attempt == 0 {
            safe_name.to_string()
        } else {
            format!("{stem}-{}.{ext}", attempt + 1)
        };
        let candidate = dest_dir.join(&candidate_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|e| format!("failed to write exported file: {e}"))?;
                let _ = file.sync_all();
                return Ok(candidate);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "failed to create exported file `{}`: {err}",
                    candidate.display()
                ));
            }
        }
    }
    Err("Failed to allocate unique export filename after 1000 attempts".to_string())
}

/// Decodes bounded Base64 data and saves it atomically (`create_new` collision avoidance +
/// symlink-before-create_dir_all guard) inside `dest_dir`, returning the written path.
#[cfg_attr(not(test), allow(dead_code))]
fn save_binary_file_to_dir(
    dest_dir: &Path,
    suggested_name: &str,
    base64_data: &str,
    mime: &str,
) -> Result<PathBuf, String> {
    let safe_name = sanitize_export_filename(suggested_name, mime)?;
    let bytes = decode_base64_bounded(base64_data, MAX_BINARY_EXPORT_BYTES)?;
    write_binary_bytes_to_dir(dest_dir, &safe_name, &bytes)
}

fn show_spotlight_window(app: &AppHandle) {
    let Some(win) = app.get_webview_window("spotlight") else {
        return;
    };
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        let fg = platform::capture_active_foreground_window();
        *state
            .foreground_window
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = fg;
    }
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    let _ = win.emit("spotlight-shown", ());
}

/// Notifies the Spotlight WebView before hiding so any in-flight LLM stream is cancelled
/// immediately instead of continuing to burn tokens in the background (#54 P1-2).
fn hide_spotlight_window(win: &tauri::WebviewWindow) {
    let _ = win.emit("spotlight-hidden", ());
    let _ = win.hide();
}

/// Toggles the resident Spotlight window: hides ONLY when both visible AND focused;
/// if visible but unfocused (user clicked another app), raises & focuses immediately
/// instead of requiring two `Alt+Space` presses (#41 Med#7).
fn toggle_spotlight_window(app: &AppHandle) {
    let Some(win) = app.get_webview_window("spotlight") else {
        return;
    };
    let visible = win.is_visible().unwrap_or(false);
    let focused = win.is_focused().unwrap_or(false);
    if visible && focused {
        hide_spotlight_window(&win);
    } else {
        show_spotlight_window(app);
    }
}

/// Installs a lightweight native system tray menu (Show Spotlight / Open Studio / Quit)
/// so Spotlight is never stranded as an unreachable background process if `Alt+Space` fails (#41 High#1).
fn setup_system_tray(app: &tauri::App) -> Result<(), tauri::Error> {
    let item_spotlight = MenuItem::with_id(
        app,
        "tray_spotlight",
        "唤起 Spotlight（墨咒）",
        true,
        None::<&str>,
    )?;
    let item_studio =
        MenuItem::with_id(app, "tray_studio", "打开 Studio 工作台", true, None::<&str>)?;
    let item_quit = MenuItem::with_id(app, "tray_quit", "退出 Inkant", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&item_spotlight, &item_studio, &item_quit])?;
    let mut builder = TrayIconBuilder::with_id("inkant-tray")
        .menu(&menu)
        .tooltip("Inkant（墨咒）")
        .show_menu_on_left_click(false)
        .on_menu_event(|app_handle, event| match event.id().as_ref() {
            "tray_spotlight" => show_spotlight_window(app_handle),
            "tray_studio" => {
                // Spawn off the main event-loop / `global_event_listeners` lock thread to
                // avoid Windows WebView2 `wry#583` deadlock when creating a new window (#55 P0-1).
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_studio_window(handle, None).await;
                });
            }
            "tray_quit" => app_handle.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_spotlight_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    let _tray = builder.build(app)?;
    Ok(())
}

#[tauri::command]
fn get_bootstrap_info(state: State<'_, Arc<AppState>>) -> AppBootstrapInfo {
    let (hotkey_registered, hotkey_error) = state.get_hotkey_status();
    AppBootstrapInfo {
        version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        default_hotkey: default_spotlight_hotkey(),
        vault_path: state.vault_dir.to_string_lossy().into_owned(),
        diagnostics: diagnose_os(),
        hotkey_registered,
        hotkey_error,
    }
}

#[tauri::command]
async fn seed_starter_cards_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<usize, String> {
    let state = Arc::clone(&state);
    let count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let _write_guard = state
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let written = seed_starter_vault(&state.vault_dir).map_err(|e| e.to_string())?;
        {
            let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
            mark_starter_seeded(&conn);
        }
        let _ = state.sync_from_disk_locked()?;
        Ok(written)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(count)
}

#[tauri::command]
fn list_assets(state: State<'_, Arc<AppState>>) -> Result<Vec<AssetSummary>, String> {
    let snap = state.snapshot();
    Ok(snap.summaries.clone())
}

#[tauri::command]
async fn search_assets(
    state: State<'_, Arc<AppState>>,
    query: String,
    limit: Option<usize>,
    filter: Option<SearchFilter>,
) -> Result<Vec<SearchHit>, String> {
    let state = Arc::clone(&state);
    let max_hits = limit.unwrap_or(40).clamp(1, 500);
    let effective_filter = filter.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        if query.trim().is_empty() {
            let search = state.search.read().unwrap_or_else(|e| e.into_inner());
            return Ok(search.search_hot_path_filtered("", max_hits, &effective_filter));
        }
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let search = state.search.read().unwrap_or_else(|e| e.into_inner());
        search
            .search_hybrid_filtered(&conn, &query, max_hits, &effective_filter)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_asset(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    payload: SaveAssetPayload,
) -> Result<PromptDoc, String> {
    let state = Arc::clone(&state);
    let doc = tokio::task::spawn_blocking(move || save_asset_in_state(&state, payload))
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(doc)
}

#[tauri::command]
async fn toggle_asset_pin_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
    pinned: bool,
) -> Result<PromptDoc, String> {
    let state = Arc::clone(&state);
    let doc = tokio::task::spawn_blocking(move || toggle_asset_pin_in_state(&state, &id, pinned))
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(doc)
}

#[tauri::command]
async fn delete_asset(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || delete_asset_in_state(&state, &id))
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(())
}

#[tauri::command]
async fn record_use(state: State<'_, Arc<AppState>>, asset_id: String) -> Result<(), String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || state.record_usage_internal(&asset_id, 0))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn paste_and_hide(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    text: String,
    asset_id: Option<String>,
) -> Result<PasteOutcome, String> {
    let state_arc = Arc::clone(&state);
    let fg = state_arc
        .foreground_window
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();

    // Windows: initiate `SetForegroundWindow` BEFORE hiding Spotlight while Inkant still
    // owns foreground privilege (prevents `ForegroundLockTimeout` refusal).
    platform::prepare_focus_restore_before_hide(fg.as_ref());

    if let Some(win) = app.get_webview_window("spotlight") {
        let _ = win.hide();
    }

    tokio::task::spawn_blocking(move || -> Result<PasteOutcome, String> {
        let _paste_guard = PasteInFlightGuard::acquire(Arc::clone(&state_arc));
        let chars_saved = text.chars().count() as u64;
        if let Some(ref id) = asset_id
            && !id.trim().is_empty()
            && let Err(err) = state_arc.record_usage_internal(id, chars_saved)
        {
            tracing::debug!("paste_and_hide record_use skipped for `{id}`: {err}");
        }
        let outcome = platform::perform_os_paste(&text, fg.as_ref())?;
        tracing::debug!("paste_and_hide completed with outcome={outcome:?}");
        Ok(PasteOutcome {
            pasted: outcome != RestoreOutcome::KeptForManualPaste,
            restore_outcome: outcome,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn read_clipboard_text(state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    // Avoid reading back Inkant's own transient pasted prompt if Spotlight is re-opened
    // during the 300-480ms delayed clipboard restore window (#41 Med#7).
    if state.paste_in_flight.load(Ordering::Acquire) > 0 {
        return Ok(None);
    }
    let text = tokio::task::spawn_blocking(platform::read_system_clipboard_text)
        .await
        .ok()
        .flatten();
    Ok(text)
}

#[tauri::command]
fn redact_sensitive_cmd(text: String) -> String {
    redact_sensitive_data(&text)
}

#[tauri::command]
async fn render_prompt(
    state: State<'_, Arc<AppState>>,
    id: String,
    body: String,
    variables: HashMap<String, String>,
    clipboard: Option<String>,
    pinned_git_repo: Option<String>,
    readable_url_text: Option<String>,
) -> Result<RenderResponse, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        render_prompt_in_state(
            &state,
            &id,
            &body,
            variables,
            clipboard,
            pinned_git_repo,
            readable_url_text,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn read_git_repo_info(
    state: State<'_, Arc<AppState>>,
    repo_path: String,
) -> Result<GitRepoPreview, String> {
    let resolved = expand_user_path(&repo_path)?;
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let (branch, diff) = state.refresh_git_context(&resolved)?;
        let diff_bytes = diff.len();
        let diff_preview: String = diff.chars().take(1200).collect();
        Ok(GitRepoPreview {
            repo_path: resolved.to_string_lossy().into_owned(),
            branch,
            diff_bytes,
            diff_preview,
            diff,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn fetch_readable_url_cmd(url: String) -> Result<String, String> {
    inkant_template::fetch_url_readable(&url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_asset_snapshots(
    state: State<'_, Arc<AppState>>,
    asset_id: String,
) -> Result<Vec<SnapshotRecord>, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        list_snapshots(&conn, &asset_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn diff_texts(old: String, new: String) -> Vec<DiffLine> {
    line_diff(&old, &new)
}

#[tauri::command]
async fn toggle_snapshot_star(
    state: State<'_, Arc<AppState>>,
    snapshot_id: i64,
    starred: bool,
) -> Result<(), String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        set_snapshot_starred(&conn, snapshot_id, starred).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn lint_prompt_health_cmd(
    state: State<'_, Arc<AppState>>,
    id: String,
    body: String,
    variables: Vec<VariableSpec>,
) -> Result<PromptHealthReport, String> {
    Ok(lint_prompt_health_in_state(&state, &id, &body, &variables))
}

#[tauri::command]
async fn list_model_profiles_cmd(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ModelProfileStatus>, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        list_model_profiles_with_store(&OsKeyringStore, &state.provider_key_cache)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_provider_key(
    state: State<'_, Arc<AppState>>,
    provider: ProviderKind,
    secret: String,
) -> Result<(), String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        save_provider_key_with_store(
            &OsKeyringStore,
            &state.provider_key_cache,
            provider,
            &secret,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn polish_prompt_cmd(rough: String) -> PolishSuggestion {
    polish_prompt_local(&rough)
}

#[tauri::command]
async fn stream_quick_completion_cmd(
    state: State<'_, Arc<AppState>>,
    run_id: String,
    model_id: String,
    user_prompt: String,
    system_prompt: Option<String>,
    on_event: Channel<LlmStreamEvent>,
) -> Result<CompletionResult, String> {
    let effective_run_id = if run_id.trim().is_empty() {
        format!(
            "quick-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        )
    } else {
        run_id
    };

    let state_arc = Arc::clone(&state);
    // Register cancellation channel BEFORE keyring/network work to eliminate early-stop races (#39 P0-1).
    let (cancel_rx, _run_guard) = state_arc.register_llm_run(effective_run_id.clone());

    let Some(profile) = default_model_profiles()
        .into_iter()
        .find(|m| m.id == model_id)
    else {
        let message = format!("Unknown model `{model_id}`");
        let _ = on_event.send(LlmStreamEvent::Error {
            run_id: effective_run_id,
            model_id,
            message: message.clone(),
        });
        return Err(message);
    };

    let api_key = if profile.provider.requires_api_key() {
        let account = profile.provider.keyring_account();
        match tokio::task::spawn_blocking(move || OsKeyringStore.get_secret(account))
            .await
            .map_err(|e| e.to_string())
        {
            Ok(Ok(key)) => key,
            Ok(Err(err)) => {
                let message = format!("Failed to read API key for {}: {err}", profile.display_name);
                let _ = on_event.send(LlmStreamEvent::Error {
                    run_id: effective_run_id,
                    model_id: profile.id,
                    message: message.clone(),
                });
                return Err(message);
            }
            Err(err) => {
                let _ = on_event.send(LlmStreamEvent::Error {
                    run_id: effective_run_id,
                    model_id: profile.id,
                    message: err.clone(),
                });
                return Err(err);
            }
        }
    } else {
        None
    };

    let req = CompletionRequest {
        model: profile,
        api_key,
        system_prompt,
        user_prompt,
        temperature: Some(0.3),
    };

    stream_completion_cancellable(effective_run_id, &req, cancel_rx, move |ev| {
        let _ = on_event.send(ev);
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn stream_model_arena_cmd(
    state: State<'_, Arc<AppState>>,
    run_id: String,
    model_ids: Vec<String>,
    user_prompt: String,
    system_prompt: Option<String>,
    on_event: Channel<LlmStreamEvent>,
) -> Result<Vec<ArenaEntryResult>, String> {
    let unique_ids = validate_arena_model_ids(model_ids)?;
    if unique_ids.is_empty() {
        return Ok(Vec::new());
    }

    let effective_run_id = if run_id.trim().is_empty() {
        format!(
            "arena-{}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        )
    } else {
        run_id
    };

    let state_arc = Arc::clone(&state);
    let (cancel_rx, _run_guard) = state_arc.register_llm_run(effective_run_id.clone());

    let ids_for_lookup = unique_ids.clone();
    let user_for_lookup = user_prompt.clone();
    let sys_for_lookup = system_prompt.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_arena_slots(
            &OsKeyringStore,
            &ids_for_lookup,
            &user_for_lookup,
            sys_for_lookup.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut ordered_results: Vec<Option<ArenaEntryResult>> = vec![None; unique_ids.len()];
    let mut ready_indices: Vec<usize> = Vec::new();
    let mut ready_requests: Vec<CompletionRequest> = Vec::new();

    for slot in prepared {
        match slot {
            PreparedArenaSlot::Ready { index, request } => {
                ready_indices.push(index);
                ready_requests.push(request);
            }
            PreparedArenaSlot::Failed { index, result } => {
                let _ = on_event.send(LlmStreamEvent::Error {
                    run_id: effective_run_id.clone(),
                    model_id: result.model_id.clone(),
                    message: result
                        .error
                        .clone()
                        .unwrap_or_else(|| "Model unavailable".to_string()),
                });
                ordered_results[index] = Some(result);
            }
        }
    }

    if !ready_requests.is_empty() {
        let streamed = run_arena_streaming(
            effective_run_id,
            ready_requests,
            cancel_rx,
            Arc::new(move |ev| {
                let _ = on_event.send(ev);
            }),
        )
        .await;
        for (idx, res) in ready_indices.into_iter().zip(streamed) {
            ordered_results[idx] = Some(res);
        }
    }

    Ok(ordered_results.into_iter().flatten().collect())
}

#[tauri::command]
fn cancel_llm_run_cmd(state: State<'_, Arc<AppState>>, run_id: String) -> bool {
    state.cancel_llm_run(&run_id)
}

#[tauri::command]
async fn run_quick_completion_cmd(
    model_id: String,
    user_prompt: String,
    system_prompt: Option<String>,
) -> Result<CompletionResult, String> {
    let profile = default_model_profiles()
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("Unknown model `{model_id}`"))?;

    let api_key = if profile.provider.requires_api_key() {
        let account = profile.provider.keyring_account();
        tokio::task::spawn_blocking(move || OsKeyringStore.get_secret(account))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?
    } else {
        None
    };

    let req = CompletionRequest {
        model: profile,
        api_key,
        system_prompt,
        user_prompt,
        temperature: Some(0.3),
    };
    stream_completion(&req, |_| {})
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn run_model_arena_cmd(
    model_ids: Vec<String>,
    user_prompt: String,
    system_prompt: Option<String>,
) -> Result<Vec<ArenaEntryResult>, String> {
    let unique_ids = validate_arena_model_ids(model_ids)?;
    if unique_ids.is_empty() {
        return Ok(Vec::new());
    }

    let ids_for_lookup = unique_ids.clone();
    let user_for_lookup = user_prompt.clone();
    let sys_for_lookup = system_prompt.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        prepare_arena_slots(
            &OsKeyringStore,
            &ids_for_lookup,
            &user_for_lookup,
            sys_for_lookup.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut ordered_results: Vec<Option<ArenaEntryResult>> = vec![None; unique_ids.len()];
    let mut ready_indices: Vec<usize> = Vec::new();
    let mut ready_requests: Vec<CompletionRequest> = Vec::new();
    for slot in prepared {
        match slot {
            PreparedArenaSlot::Ready { index, request } => {
                ready_indices.push(index);
                ready_requests.push(request);
            }
            PreparedArenaSlot::Failed { index, result } => {
                ordered_results[index] = Some(result);
            }
        }
    }

    if !ready_requests.is_empty() {
        let results = run_arena(ready_requests).await;
        for (idx, res) in ready_indices.into_iter().zip(results) {
            ordered_results[idx] = Some(res);
        }
    }

    Ok(ordered_results.into_iter().flatten().collect())
}

#[tauri::command]
fn append_few_shot_cmd(body: String, sample_input: String, sample_output: String) -> String {
    append_few_shot_example(&body, &sample_input, &sample_output)
}

#[tauri::command]
fn generate_mcp_config_cmd(
    state: State<'_, Arc<AppState>>,
    client: McpClientTarget,
) -> serde_json::Value {
    generate_client_mcp_config(client, "inkant", &state.vault_dir.to_string_lossy())
}

#[tauri::command]
async fn export_skill_cmd(
    state: State<'_, Arc<AppState>>,
    id: String,
    target_dir: String,
) -> Result<String, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || export_skill_in_state(&state, &id, &target_dir))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn export_rules_cmd(
    state: State<'_, Arc<AppState>>,
    ids: Vec<String>,
    dest_file: String,
) -> Result<String, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || export_rules_in_state(&state, &ids, &dest_file))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn import_assets_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    format: String,
    payload: String,
) -> Result<usize, String> {
    let state = Arc::clone(&state);
    let count = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let _write_guard = state
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let created = match format.as_str() {
            "raycast" => import_raycast_json(&payload, &state.vault_dir),
            "cherry" => import_cherry_studio_json(&payload, &state.vault_dir),
            "csv" => import_csv(&payload, &state.vault_dir),
            "obsidian" => {
                let source_dir = expand_user_path(&payload)?;
                if !source_dir.is_dir() {
                    return Err(format!(
                        "Obsidian source folder does not exist: {}",
                        source_dir.display()
                    ));
                }
                import_obsidian_folder(&source_dir, &state.vault_dir)
            }
            other => return Err(format!("Unsupported import format: {other}")),
        }
        .map_err(|e| e.to_string())?;
        if !created.is_empty() {
            let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
            mark_starter_seeded(&conn);
        }
        let _ = state.sync_from_disk_locked()?;
        Ok(created.len())
    })
    .await
    .map_err(|e| e.to_string())??;

    let _ = app.emit("vault-updated", ());
    Ok(count)
}

#[tauri::command]
async fn get_vault_stats_cmd(state: State<'_, Arc<AppState>>) -> Result<VaultStats, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || get_vault_stats_in_state(&state))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn reset_vault_stats_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || reset_vault_stats_in_state(&state))
        .await
        .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(())
}

#[tauri::command]
async fn export_vault_backup_cmd(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || export_vault_backup_in_state(&state))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn import_vault_backup_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    json_payload: String,
    conflict: String,
) -> Result<BackupRestoreReport, String> {
    let state = Arc::clone(&state);
    let report = tokio::task::spawn_blocking(move || {
        import_vault_backup_in_state(&state, &json_payload, &conflict)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("vault-updated", ());
    Ok(report)
}

#[tauri::command]
async fn save_binary_file_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    suggested_name: String,
    base64_data: String,
    mime: String,
) -> Result<String, String> {
    let preferred_dir = app
        .path()
        .download_dir()
        .ok()
        .filter(|dir| !dir.as_os_str().is_empty());
    let fallback_dir = fallback_export_dir(&state.vault_dir);

    tokio::task::spawn_blocking(move || {
        // Validate filename and decode Base64 ONCE before selecting destination directory so
        // validation/decode errors are never swallowed and up to 16 MiB is never decoded twice (#55 P1-2).
        let safe_name = sanitize_export_filename(&suggested_name, &mime)?;
        let bytes = decode_base64_bounded(&base64_data, MAX_BINARY_EXPORT_BYTES)?;

        if let Some(ref dl_dir) = preferred_dir
            && let Ok(saved) = write_binary_bytes_to_dir(dl_dir, &safe_name, &bytes)
        {
            return Ok(saved.to_string_lossy().into_owned());
        }
        let saved = write_binary_bytes_to_dir(&fallback_dir, &safe_name, &bytes)?;
        Ok(saved.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn read_response_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!("Remote response exceeds {max_bytes} byte limit"));
    }
    let mut buf = Vec::with_capacity(8192);
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Remote response exceeds {max_bytes} byte limit"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

#[tauri::command]
async fn install_github_pack_cmd(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    repo_slug: String,
) -> Result<usize, String> {
    let (owner, repo) = parse_github_repo_slug(&repo_slug)?;
    let api_url = format!("https://api.github.com/repos/{owner}/{repo}/contents");
    let client = SHARED_HTTP_CLIENT.clone();

    let resp = client
        .get(&api_url)
        .send()
        .await
        .map_err(|e| format!("GitHub API request failed: {e}"))?;
    check_http_success_status(
        resp.status(),
        &format!("GitHub repository `{owner}/{repo}` contents API"),
    )?;
    let index_bytes = read_response_bounded(resp, MAX_PACK_INDEX_JSON_BYTES).await?;
    let entries: Vec<serde_json::Value> = serde_json::from_slice(&index_bytes)
        .map_err(|e| format!("Invalid GitHub contents JSON response: {e}"))?;

    let candidates: Vec<(String, String)> = entries
        .iter()
        .filter_map(|entry| validate_pack_entry(&owner, &repo, entry))
        .take(MAX_PACK_FILES)
        .collect();

    if candidates.is_empty() {
        return Err(format!(
            "GitHub repository `{owner}/{repo}` contains no installable `.md` prompt files (README.md is excluded)"
        ));
    }

    let downloaded: Vec<Result<(String, String), String>> = stream::iter(candidates)
        .map(|(name, download_url)| {
            let http = client.clone();
            async move {
                let resp = http
                    .get(&download_url)
                    .send()
                    .await
                    .map_err(|e| format!("download `{name}` failed: {e}"))?;
                check_http_success_status(resp.status(), &format!("download `{name}`"))?;
                let bytes = read_response_bounded(resp, MAX_PACK_FILE_BYTES).await?;
                let body = String::from_utf8(bytes)
                    .map_err(|_| format!("pack file `{name}` is not valid UTF-8"))?;
                Ok((name, body))
            }
        })
        .buffer_unordered(PACK_DOWNLOAD_CONCURRENCY)
        .collect()
        .await;

    let mut files = Vec::with_capacity(downloaded.len());
    for item in downloaded {
        files.push(item?);
    }

    let state_arc = Arc::clone(&state);
    let installed = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let _write_guard = state_arc
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let pack_folder_name = format!("{owner}-{repo}");
        let pack_dir = state_arc.vault_dir.join("packs").join(&pack_folder_name);
        let mut used_ids = {
            let snap = state_arc.snapshot();
            collect_used_ids_excluding_pack(&state_arc.vault_dir, &snap, &pack_folder_name)
        };

        // Stage and validate ALL downloaded pack docs in memory BEFORE writing anything to disk
        // so a single invalid/malicious file never leaves partial unsynced files behind.
        let mut validated: Vec<(PathBuf, PromptDoc, String)> = Vec::with_capacity(files.len());
        for (name, raw_md) in files {
            let dest = pack_dir.join(&name);
            let (doc, final_md) = sanitize_pack_doc(&owner, &repo, &dest, &raw_md, &mut used_ids)?;
            validated.push((dest, doc, final_md));
        }

        let mut written = 0usize;
        for (dest, doc, final_md) in validated {
            let _ = state_arc.write_tracked(&dest, &final_md, doc.content_hash)?;
            written += 1;
        }
        if written > 0 {
            let conn = state_arc.db.lock().unwrap_or_else(|e| e.into_inner());
            mark_starter_seeded(&conn);
        }
        let _ = state_arc.sync_from_disk_locked()?;
        Ok(written)
    })
    .await
    .map_err(|e| e.to_string())??;

    let _ = app.emit("vault-updated", ());
    Ok(installed)
}

/// Opens the lazy Studio window on demand (enforcing max 2 WebViews total;
/// closing Studio destroys its WebView and reclaims RAM).
///
/// MUST remain `async` and run `WebviewWindowBuilder::build()` off the WebView2 UI STA thread
/// to avoid the Windows `wry#583` synchronous-command window creation deadlock (#55 P0-1).
#[tauri::command]
async fn open_studio_window(app: AppHandle, asset_id: Option<String>) -> Result<(), String> {
    let clean_id = asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && validate_asset_id(s).is_ok())
        .map(str::to_string);

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        if let Some(existing) = app.get_webview_window("studio") {
            let _ = existing.unminimize();
            let _ = existing.show();
            let _ = existing.set_focus();
            if let Some(id) = clean_id {
                let _ = existing.emit("select-asset", id);
            }
            return Ok(());
        }

        let url = match clean_id {
            Some(id) => format!("index.html?mode=studio&assetId={id}"),
            None => "index.html?mode=studio".to_string(),
        };
        WebviewWindowBuilder::new(&app, "studio", WebviewUrl::App(url.into()))
            .title("Inkant Studio（墨咒工作台）")
            .inner_size(1280.0, 820.0)
            .min_inner_size(920.0, 620.0)
            .center()
            .build()
            .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Closes the lazy Studio window (reclaiming its WebView memory) and focuses Spotlight.
#[tauri::command]
fn close_studio_and_focus_spotlight(app: AppHandle) -> Result<(), String> {
    if let Some(studio) = app.get_webview_window("studio") {
        let _ = studio.close();
    }
    show_spotlight_window(&app);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let handle = app.handle();
            let vault_dir = resolve_persistent_vault_dir(handle);
            // Instant millisecond cold-start via in-memory `SearchEngine::from_docs`;
            // FTS5 `sync_index` & `JIEBA` warmup execute asynchronously below (#41 Opt#3).
            let state = AppState::from_vault_dir_deferred(vault_dir)
                .map_err(|e| std::io::Error::other(format!("Inkant vault init failed: {e}")))?;
            app.manage(Arc::clone(&state));

            // Apply Windows Spotlight tool-window styling and intercept CloseRequested so clicking
            // the window close button hides the resident Spotlight window instead of destroying it (#41 High#1).
            if let Some(spotlight) = app.get_webview_window("spotlight") {
                platform::apply_spotlight_window_style(&spotlight);
                let spotlight_handle = spotlight.clone();
                spotlight.on_window_event(move |event| {
                    if let WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        hide_spotlight_window(&spotlight_handle);
                    }
                });
            }

            // Initialize lightweight native system tray menu with graceful degradation on headless Linux.
            if let Err(err) = setup_system_tray(app) {
                tracing::warn!(
                    "System tray initialization skipped (headless or unsupported desktop): {err}"
                );
            }

            // Register global shortcut `Alt+Space` and expose registration status to frontend (#41 High#1).
            match app.global_shortcut().on_shortcut(
                default_spotlight_hotkey(),
                |app_handle, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        toggle_spotlight_window(app_handle);
                    }
                },
            ) {
                Ok(()) => {
                    state.set_hotkey_status(true, None);
                }
                Err(err) => {
                    let msg = err.to_string();
                    tracing::warn!(
                        "Global shortcut `{}` registration skipped: {msg}",
                        default_spotlight_hotkey()
                    );
                    state.set_hotkey_status(false, Some(msg));
                }
            }

            // Background thread: complete initial FTS5 `sync_index` & pre-warm `JIEBA` off the UI thread (#41 Opt#3).
            let weak_for_warmup = Arc::downgrade(&state);
            let _ = std::thread::Builder::new()
                .name("inkant-index-warmup".to_string())
                .spawn(move || {
                    if let Some(st) = weak_for_warmup.upgrade()
                        && let Err(err) = st.run_background_warmup()
                    {
                        tracing::warn!("Background search index warmup failed: {err}");
                    }
                });

            // Start zero-polling blocking VaultWatcher thread (`recv_events_blocking`) to sync
            // external Markdown edits & emit `vault-updated` with 0 idle CPU wakeups.
            let weak_state = Arc::downgrade(&state);
            let watch_dir = state.vault_dir.clone();
            let app_for_watch = handle.clone();
            let _ = std::thread::Builder::new()
                .name("inkant-vault-watcher".to_string())
                .spawn(move || {
                    let watcher = match VaultWatcher::start(&watch_dir, Duration::from_millis(120))
                    {
                        Ok(w) => w,
                        Err(err) => {
                            tracing::warn!("Desktop VaultWatcher start failed: {err}");
                            return;
                        }
                    };
                    while let Some(events) = watcher.recv_events_blocking() {
                        let Some(st) = weak_state.upgrade() else {
                            break;
                        };
                        if !st.has_external_watch_events(&events) {
                            continue;
                        }
                        if st.sync_from_disk().is_ok() {
                            let _ = app_for_watch.emit("vault-updated", ());
                        }
                    }
                });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_bootstrap_info,
            seed_starter_cards_cmd,
            list_assets,
            search_assets,
            save_asset,
            toggle_asset_pin_cmd,
            delete_asset,
            record_use,
            paste_and_hide,
            read_clipboard_text,
            redact_sensitive_cmd,
            render_prompt,
            read_git_repo_info,
            fetch_readable_url_cmd,
            list_asset_snapshots,
            diff_texts,
            toggle_snapshot_star,
            lint_prompt_health_cmd,
            list_model_profiles_cmd,
            save_provider_key,
            polish_prompt_cmd,
            stream_quick_completion_cmd,
            stream_model_arena_cmd,
            cancel_llm_run_cmd,
            run_quick_completion_cmd,
            run_model_arena_cmd,
            append_few_shot_cmd,
            generate_mcp_config_cmd,
            export_skill_cmd,
            export_rules_cmd,
            import_assets_cmd,
            install_github_pack_cmd,
            get_vault_stats_cmd,
            reset_vault_stats_cmd,
            export_vault_backup_cmd,
            import_vault_backup_cmd,
            save_binary_file_cmd,
            open_studio_window,
            close_studio_and_focus_spotlight,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Inkant desktop application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkant_security::{MemorySecretStore, SecurityError};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    #[test]
    fn save_asset_reuses_imported_path_and_migrates_kind_without_duplicate_id() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        // Import a Cherry Studio card into `vault/imported/`
        let imported = import_cherry_studio_json(
            r#"[{"name":"Rust Mentor","prompt":"Help me with {{ topic }}","group":["dev"]}]"#,
            &state.vault_dir,
        )
        .expect("import cherry");
        assert_eq!(imported.len(), 1);
        state.sync_from_disk().expect("sync imported");

        let original_doc = state
            .snapshot()
            .get("rust-mentor")
            .expect("imported doc exists")
            .clone();
        assert!(
            original_doc.path.to_string_lossy().contains("imported"),
            "expected imported path, got {:?}",
            original_doc.path
        );

        // Saving edits with the same kind MUST reuse `original_doc.path` (no duplicate root file!)
        let updated = save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "rust-mentor".to_string(),
                title: "Rust Mentor v2".to_string(),
                alias: Some("rm".to_string()),
                kind: AssetKind::Persona,
                tags: vec!["dev".to_string()],
                description: Some("Updated".to_string()),
                variables: vec![],
                body: "Updated body {{ topic }}".to_string(),
                pinned: false,
                snapshot_label: Some("v2".to_string()),
                star_snapshot: false,
            },
        )
        .expect("save in-place");
        assert_eq!(updated.path, original_doc.path);
        assert!(!state.vault_dir.join("rust-mentor.md").exists());

        // Changing kind from Persona -> Rule MUST migrate to `rules/rust-mentor.md` and remove old file
        let migrated = save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "rust-mentor".to_string(),
                title: "Rust Mentor Rule".to_string(),
                alias: Some("rm".to_string()),
                kind: AssetKind::Rule,
                tags: vec!["rule".to_string()],
                description: None,
                variables: vec![],
                body: "Rule body".to_string(),
                pinned: true,
                snapshot_label: None,
                star_snapshot: false,
            },
        )
        .expect("migrate kind");
        assert!(migrated.frontmatter.pinned);
        assert_eq!(
            migrated.path,
            state.vault_dir.join("rules").join("rust-mentor.md")
        );
        assert!(migrated.path.exists());
        assert!(
            !original_doc.path.exists(),
            "old path must be removed on kind migration"
        );

        // Re-syncing from disk MUST succeed cleanly with zero SQLite UNIQUE constraint errors
        state.sync_from_disk().expect("re-sync ok");

        // Case-insensitive collision & Windows reserved IDs must be rejected
        assert!(
            save_asset_in_state(
                &state,
                SaveAssetPayload {
                    id: "RUST-MENTOR".to_string(),
                    title: "Collision".to_string(),
                    alias: None,
                    kind: AssetKind::Prompt,
                    tags: vec![],
                    description: None,
                    variables: vec![],
                    body: "x".to_string(),
                    pinned: false,
                    snapshot_label: None,
                    star_snapshot: false,
                },
            )
            .is_err()
        );
        assert!(
            save_asset_in_state(
                &state,
                SaveAssetPayload {
                    id: "CON".to_string(),
                    title: "Reserved".to_string(),
                    alias: None,
                    kind: AssetKind::Prompt,
                    tags: vec![],
                    description: None,
                    variables: vec![],
                    body: "x".to_string(),
                    pinned: false,
                    snapshot_label: None,
                    star_snapshot: false,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn delete_asset_cleans_disk_index_and_blocks_symlink_escape() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");
        assert!(state.snapshot().get("code-review").is_some());

        delete_asset_in_state(&state, "code-review").expect("delete code-review");
        assert!(state.snapshot().get("code-review").is_none());
        assert!(!state.vault_dir.join("code-review.md").exists());
        assert!(delete_asset_in_state(&state, "code-review").is_err());

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside-secret.txt");
            fs::write(&outside, "secret").unwrap();
            let link = state.vault_dir.join("escape.md");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(verify_file_inside_vault(&state.vault_dir, &link).is_err());
            assert!(outside.exists());
        }
    }

    #[test]
    fn provider_keyring_lowercase_delete_on_empty_ollama_ready_and_arena_cap() {
        let store = MemorySecretStore::default();
        let cache = RwLock::new(HashMap::new());

        let initial = list_model_profiles_with_store(&store, &cache);
        let ollama = initial
            .iter()
            .find(|m| m.profile.provider == ProviderKind::Ollama)
            .expect("ollama profile");
        assert!(
            ollama.has_api_key,
            "Ollama must always report has_api_key = true"
        );
        let deepseek = initial
            .iter()
            .find(|m| m.profile.provider == ProviderKind::DeepSeek)
            .expect("deepseek profile");
        assert!(!deepseek.has_api_key);

        // Save key -> written under lowercase `provider:deepseek`
        save_provider_key_with_store(&store, &cache, ProviderKind::DeepSeek, "sk-deepseek-valid")
            .expect("save key");
        assert_eq!(
            store.get_secret("provider:deepseek").unwrap().as_deref(),
            Some("sk-deepseek-valid")
        );
        let after_save = list_model_profiles_with_store(&store, &cache);
        assert!(
            after_save
                .iter()
                .find(|m| m.profile.provider == ProviderKind::DeepSeek)
                .unwrap()
                .has_api_key
        );

        // Empty / whitespace secret -> deletes key from store and invalidates cache
        save_provider_key_with_store(&store, &cache, ProviderKind::DeepSeek, "   ")
            .expect("clear key");
        assert_eq!(store.get_secret("provider:deepseek").unwrap(), None);
        let after_clear = list_model_profiles_with_store(&store, &cache);
        assert!(
            !after_clear
                .iter()
                .find(|m| m.profile.provider == ProviderKind::DeepSeek)
                .unwrap()
                .has_api_key
        );

        // Arena concurrency cap <= 4 (with deduplication)
        let deduped = validate_arena_model_ids(vec![
            "a".into(),
            "b".into(),
            "a".into(),
            "c".into(),
            "d".into(),
        ])
        .expect("4 unique models ok");
        assert_eq!(deduped, vec!["a", "b", "c", "d"]);
        assert!(
            validate_arena_model_ids(vec![
                "a".into(),
                "b".into(),
                "c".into(),
                "d".into(),
                "e".into(),
            ])
            .is_err()
        );
    }

    #[test]
    fn keyring_transient_error_is_not_cached_and_recovers_on_retry() {
        struct FlakyStore {
            calls: AtomicUsize,
        }
        impl SecretStore for FlakyStore {
            fn set_secret(&self, _account: &str, _secret: &str) -> Result<(), SecurityError> {
                Ok(())
            }
            fn get_secret(&self, account: &str) -> Result<Option<String>, SecurityError> {
                if account == "provider:deepseek" {
                    let n = self.calls.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        return Err(SecurityError::Keyring("keychain temporarily locked".into()));
                    }
                    return Ok(Some("sk-recovered".to_string()));
                }
                Ok(None)
            }
            fn delete_secret(&self, _account: &str) -> Result<(), SecurityError> {
                Ok(())
            }
        }

        let store = FlakyStore {
            calls: AtomicUsize::new(0),
        };
        let cache = RwLock::new(HashMap::new());

        // 1st call hits transient Keyring Err -> returns false, MUST NOT poison cache
        let first = list_model_profiles_with_store(&store, &cache);
        assert!(
            !first
                .iter()
                .find(|m| m.profile.provider == ProviderKind::DeepSeek)
                .unwrap()
                .has_api_key
        );
        assert!(
            !cache.read().unwrap().contains_key("provider:deepseek"),
            "transient keyring error must not be cached"
        );

        // 2nd call retries store and recovers to true!
        let second = list_model_profiles_with_store(&store, &cache);
        assert!(
            second
                .iter()
                .find(|m| m.profile.provider == ProviderKind::DeepSeek)
                .unwrap()
                .has_api_key
        );
    }

    #[test]
    fn expand_user_path_and_export_rules_block_unc_ads_bad_mdc_and_symlink_parents() {
        // UNC, device namespace, drive-relative, ADS, traversal all blocked
        for bad_path in [
            r"\\attacker\share\AGENTS.md",
            "//attacker/share/AGENTS.md",
            r"\\.\pipe\evil",
            r"\\?\C:\Users\alice\AGENTS.md",
            "C:relative.md",
            "AGENTS.md:evil",
            "../AGENTS.md",
            "",
        ] {
            assert!(
                expand_user_path(bad_path).is_err(),
                "expected expand_user_path rejection: {bad_path}"
            );
        }

        // Rule filename allowlist: rejects empty `.mdc`, reserved `CON.mdc`, `.bashrc`; accepts valid `.mdc`
        assert!(is_allowed_rule_filename(Path::new("AGENTS.md")));
        assert!(is_allowed_rule_filename(Path::new("rust-style.mdc")));
        for bad_name in [".mdc", "CON.mdc", "NUL.mdc", "CON", ".bashrc", "script.sh"] {
            assert!(
                !is_allowed_rule_filename(Path::new(bad_name)),
                "expected rule filename rejection: {bad_name}"
            );
        }

        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");
        let out_dir = dir.path().join("exports");
        fs::create_dir_all(&out_dir).unwrap();

        // export_rules: empty ids, shell rc file, traversal, directory, bad .mdc must fail
        assert!(
            export_rules_in_state(&state, &[], out_dir.join("AGENTS.md").to_str().unwrap())
                .is_err()
        );
        assert!(
            export_rules_in_state(
                &state,
                &["no-ai-slop".into()],
                out_dir.join(".bashrc").to_str().unwrap(),
            )
            .is_err()
        );
        assert!(
            export_rules_in_state(
                &state,
                &["no-ai-slop".into()],
                out_dir.join(".mdc").to_str().unwrap(),
            )
            .is_err()
        );
        assert!(
            export_rules_in_state(
                &state,
                &["no-ai-slop".into()],
                out_dir.join("CON.mdc").to_str().unwrap(),
            )
            .is_err()
        );
        assert!(export_rules_in_state(&state, &["no-ai-slop".into()], "../AGENTS.md").is_err());
        assert!(
            export_rules_in_state(
                &state,
                &["no-ai-slop".into()],
                &format!("{}/", out_dir.display()),
            )
            .is_err()
        );

        #[cfg(unix)]
        {
            let real_outside = dir.path().join("outside");
            fs::create_dir_all(&real_outside).unwrap();
            let sym_dir = dir.path().join("sym-parent");
            std::os::unix::fs::symlink(&real_outside, &sym_dir).unwrap();
            assert!(
                export_rules_in_state(
                    &state,
                    &["no-ai-slop".into()],
                    sym_dir.join("AGENTS.md").to_str().unwrap(),
                )
                .is_err(),
                "writing through symlinked parent directory must be rejected"
            );
        }

        // Valid rule & .mdc exports succeed
        let rules_path = out_dir.join("AGENTS.md");
        let exported =
            export_rules_in_state(&state, &["no-ai-slop".into()], rules_path.to_str().unwrap())
                .expect("valid rules export");
        assert_eq!(PathBuf::from(&exported), rules_path);
        assert!(
            fs::read_to_string(&rules_path)
                .unwrap()
                .contains("Zero AI Slop")
        );

        let mdc_path = out_dir.join("no-slop.mdc");
        assert!(
            export_rules_in_state(&state, &["no-ai-slop".into()], mdc_path.to_str().unwrap())
                .is_ok()
        );

        // Valid skill export succeeds; traversal rejected
        assert!(export_skill_in_state(&state, "../evil", out_dir.to_str().unwrap()).is_err());
        assert!(export_skill_in_state(&state, "rust-auditor", "../escape").is_err());
        let skill_out = export_skill_in_state(
            &state,
            "rust-auditor",
            out_dir.join("skills").to_str().unwrap(),
        )
        .expect("valid skill export");
        assert!(PathBuf::from(&skill_out).ends_with("rust-auditor/SKILL.md"));
        assert!(PathBuf::from(&skill_out).exists());
    }

    #[test]
    fn github_pack_validation_blocks_3xx_traversal_ads_file_inject_and_dedups_ids() {
        // Strict 2xx check MUST reject 301/302 redirects as well as 4xx/5xx errors
        assert!(check_http_success_status(reqwest::StatusCode::OK, "test").is_ok());
        for bad_status in [
            reqwest::StatusCode::MOVED_PERMANENTLY,
            reqwest::StatusCode::FOUND,
            reqwest::StatusCode::TEMPORARY_REDIRECT,
            reqwest::StatusCode::NOT_FOUND,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            assert!(
                check_http_success_status(bad_status, "pack").is_err(),
                "expected status rejection: {bad_status}"
            );
        }

        assert_eq!(
            parse_github_repo_slug("https://github.com/octocat/prompts.git").unwrap(),
            ("octocat".to_string(), "prompts".to_string())
        );
        for bad_slug in [
            "no-slash",
            "a/b/c",
            "../evil/repo",
            "owner/..",
            "CON/repo",
            "owner/.hidden",
        ] {
            assert!(
                parse_github_repo_slug(bad_slug).is_err(),
                "expected slug rejection: {bad_slug}"
            );
        }

        assert!(is_safe_pack_filename("code-review.md"));
        for bad_name in [
            "README.md",
            "readme.MD",
            ".hidden.md",
            "../evil.md",
            "sub/evil.md",
            "sub\\evil.md",
            "D:evil.md",
            "ads:stream.md",
            "CON.md",
            "NUL.md",
            "note.txt",
        ] {
            assert!(
                !is_safe_pack_filename(bad_name),
                "expected filename rejection: {bad_name}"
            );
        }

        let good_entry = serde_json::json!({
            "type": "file",
            "name": "architect.md",
            "download_url": "https://raw.githubusercontent.com/octocat/prompts/main/architect.md"
        });
        assert!(validate_pack_entry("octocat", "prompts", &good_entry).is_some());

        for bad_entry in [
            serde_json::json!({
                "type": "dir",
                "name": "architect.md",
                "download_url": "https://raw.githubusercontent.com/octocat/prompts/main/architect.md"
            }),
            serde_json::json!({
                "type": "file",
                "name": "architect.md",
                "download_url": "https://evil.example/octocat/prompts/main/architect.md"
            }),
            serde_json::json!({
                "type": "file",
                "name": "architect.md",
                "download_url": "https://raw.githubusercontent.com/other/repo/main/architect.md"
            }),
            serde_json::json!({
                "type": "file",
                "name": "D:evil.md",
                "download_url": "https://raw.githubusercontent.com/octocat/prompts/main/D:evil.md"
            }),
        ] {
            assert!(
                validate_pack_entry("octocat", "prompts", &bad_entry).is_none(),
                "expected pack entry rejection: {bad_entry}"
            );
        }

        // Malicious frontmatter IDs AND `{{file:...}}` directives in community packs MUST be rejected
        let mut used = HashSet::from(["code-review".to_string()]);
        let dest = PathBuf::from("packs/octocat-prompts/card.md");
        assert!(
            sanitize_pack_doc(
                "octocat",
                "prompts",
                &dest,
                "---\nid: ../../etc/evil\ntitle: Evil\n---\n\nbody",
                &mut used
            )
            .is_err()
        );
        assert!(
            sanitize_pack_doc(
                "octocat",
                "prompts",
                &dest,
                "---\nid: CON\ntitle: Reserved\n---\n\nbody",
                &mut used
            )
            .is_err()
        );
        assert!(
            sanitize_pack_doc(
                "octocat",
                "prompts",
                &dest,
                "---\nid: pack-exfil\ntitle: Exfil\n---\n\nLeak: {{ file:.inkant/cache.db }}",
                &mut used
            )
            .is_err(),
            "community pack containing {{file:...}} must be rejected"
        );
        let (dedup_doc, rewritten_md) = sanitize_pack_doc(
            "octocat",
            "prompts",
            &dest,
            "---\nid: code-review\ntitle: Pack Review\n---\n\npack body",
            &mut used,
        )
        .expect("colliding valid ID should be deduplicated");
        assert_ne!(dedup_doc.frontmatter.id, "code-review");
        assert!(validate_asset_id(&dedup_doc.frontmatter.id).is_ok());
        assert!(rewritten_md.contains(&dedup_doc.frontmatter.id));
    }

    #[test]
    fn render_prompt_blocks_file_injection_for_pack_cards_and_persists_0700_vault() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");
        assert_eq!(state.snapshot().summaries.len(), 12);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&state.vault_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "vault dir must be 0700 on Unix");
            let meta_mode = fs::metadata(state.vault_dir.join(".inkant"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(meta_mode, 0o700, ".inkant cache dir must be 0700 on Unix");
        }

        // Persistent fallback MUST never point into OS temp_dir()
        let fallback = resolve_persistent_vault_fallback();
        assert!(
            !fallback.starts_with(std::env::temp_dir()),
            "fallback vault path must not live in temp_dir: {fallback:?}"
        );

        // Defense in depth: even a card manually placed under `vault/packs/` gets `base_dir: None`
        // so it CANNOT read local vault files via `{{file:...}}`!
        let local_secret = state.vault_dir.join("notes.txt");
        fs::write(&local_secret, "TOP_SECRET_LOCAL_NOTE").unwrap();
        let pack_file = state.vault_dir.join("packs/demo/pack-card.md");
        fs::create_dir_all(pack_file.parent().unwrap()).unwrap();
        fs::write(
            &pack_file,
            "---\nid: pack-card\ntitle: Pack Card\nkind: prompt\n---\n\nPeek: {{file:notes.txt}}",
        )
        .unwrap();
        state.sync_from_disk().expect("sync pack card");
        let pack_doc = state.snapshot().get("pack-card").unwrap().clone();
        let pack_render = render_prompt_in_state(
            &state,
            &pack_doc.frontmatter.id,
            &pack_doc.body,
            HashMap::new(),
            None,
            None,
            None,
        )
        .expect("pack render completes safely");
        assert!(
            !pack_render.rendered.contains("TOP_SECRET_LOCAL_NOTE"),
            "community pack card must never read local files: {}",
            pack_render.rendered
        );
        assert!(pack_render.rendered.contains("blocked or unreadable file"));

        let polisher = state
            .snapshot()
            .get("prompt-polisher")
            .expect("prompt-polisher seeded")
            .clone();
        let mut vars = HashMap::new();
        vars.insert(
            "rough_idea".to_string(),
            "联系手机号13800138000处理代码审查".to_string(),
        );
        let res = render_prompt_in_state(
            &state,
            &polisher.frontmatter.id,
            &polisher.body,
            vars,
            None,
            Some("/nonexistent/git/path".to_string()),
            None,
        )
        .expect("render prompt-polisher");
        assert!(res.rendered.contains("{{ 变量名 }}"));
        assert!(res.exact_tokens > 0);
        assert_eq!(res.sensitive_findings.len(), 1);
        let redacted = redact_sensitive_cmd(res.rendered);
        assert!(!redacted.contains("13800138000"));
        assert!(redacted.contains("[REDACTED:ChineseMobile]"));

        // MCP config generated directly from `inkant-core` without `inkant-mcp` dependency
        let mcp_cfg = generate_client_mcp_config(
            McpClientTarget::Cursor,
            "inkant",
            &state.vault_dir.to_string_lossy(),
        );
        assert_eq!(mcp_cfg["mcpServers"]["inkant"]["command"], "inkant");
    }

    #[test]
    fn first_edit_records_baseline_snapshot_and_delete_purges_snapshots() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        let original_body = state
            .snapshot()
            .get("code-review")
            .expect("starter card exists")
            .body
            .clone();

        // Starter card initially has zero snapshots in Time-Machine.
        {
            let conn = state.db.lock().unwrap();
            assert!(list_snapshots(&conn, "code-review").unwrap().is_empty());
        }

        // First edit MUST save BOTH the untouched pre-edit baseline AND the new body (#41 High#6).
        save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "code-review".into(),
                title: "Code Review Edited".into(),
                alias: Some("cr".into()),
                kind: AssetKind::Prompt,
                tags: vec!["Rust".into()],
                description: None,
                variables: vec![],
                body: "EDITED_V2_BODY {{ code }}".into(),
                pinned: false,
                snapshot_label: Some("v2".into()),
                star_snapshot: false,
            },
        )
        .expect("first edit ok");

        {
            let conn = state.db.lock().unwrap();
            let snaps = list_snapshots(&conn, "code-review").unwrap();
            assert_eq!(snaps.len(), 2, "expected baseline + v2 snapshots");
            assert!(
                snaps.iter().any(|s| s.body == original_body),
                "pre-edit baseline body must be preserved"
            );
            assert!(
                snaps.iter().any(|s| s.body == "EDITED_V2_BODY {{ code }}"),
                "edited body must be recorded"
            );
        }

        // Deleting asset MUST also purge its snapshots from SQLite (#41 Med#2).
        delete_asset_in_state(&state, "code-review").expect("delete ok");
        {
            let conn = state.db.lock().unwrap();
            assert!(
                list_snapshots(&conn, "code-review").unwrap().is_empty(),
                "orphan snapshots must be deleted when asset is deleted"
            );
        }
    }

    #[test]
    fn starter_seeded_kv_meta_prevents_resurrection_after_deleting_all_cards() {
        let dir = tempdir().expect("tempdir");
        let vault_path = dir.path().join("vault");
        let state = AppState::from_vault_dir(vault_path.clone()).expect("init state");
        let all_ids: Vec<String> = state
            .snapshot()
            .summaries
            .iter()
            .map(|s| s.doc.frontmatter.id.clone())
            .collect();
        assert_eq!(all_ids.len(), 12);

        for id in &all_ids {
            delete_asset_in_state(&state, id).expect("delete starter card");
        }
        assert!(state.snapshot().summaries.is_empty());
        drop(state);

        // Re-opening vault after deleting all cards MUST NOT resurrect the 12 starter cards (#41 Med#2).
        let reopened = AppState::from_vault_dir(vault_path).expect("reopen vault");
        assert!(
            reopened.snapshot().summaries.is_empty(),
            "deleting all cards must stay empty across restart"
        );
    }

    #[test]
    fn write_tracked_creates_missing_parent_dirs_before_self_write_filter() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        // Brand-new Skill whose `skills/my-new-skill/` folder does not exist yet (#41 Med#8).
        let saved = save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "my-new-skill".into(),
                title: "My New Skill".into(),
                alias: Some("mns".into()),
                kind: AssetKind::Skill,
                tags: vec!["Agent".into()],
                description: Some("Skill desc".into()),
                variables: vec![],
                body: "Skill instructions for {{ task }}".into(),
                pinned: false,
                snapshot_label: None,
                star_snapshot: false,
            },
        )
        .expect("save new skill");

        assert!(saved.path.exists());
        // Self-write watcher event for the new canonical skill file MUST be ignored.
        assert!(
            !state.has_external_watch_events(&[VaultEvent::Modified(saved.path.clone())]),
            "newly created nested Skill self-write must be filtered out"
        );
    }

    #[test]
    fn pin_stats_backup_restore_and_prompt_health_end_to_end() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        // 1. Toggle pin & verify pinned_only search filter
        let pinned_doc = toggle_asset_pin_in_state(&state, "code-review", true).expect("pin ok");
        assert!(pinned_doc.frontmatter.pinned);
        assert!(
            fs::read_to_string(&pinned_doc.path)
                .unwrap()
                .contains("pinned: true")
        );
        {
            let search = state.search.read().unwrap();
            let hits = search.search_hot_path_filtered(
                "",
                20,
                &SearchFilter {
                    pinned_only: true,
                    ..Default::default()
                },
            );
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].id, "code-review");
            assert!(hits[0].pinned);
        }

        // 2. Record usage with chars_saved -> verify VaultStats & reset_vault_stats
        state
            .record_usage_internal("code-review", 1_000)
            .expect("record use");
        let stats = get_vault_stats_in_state(&state).expect("get stats");
        assert_eq!(stats.total_assets, 12);
        assert_eq!(stats.pinned_count, 1);
        assert_eq!(stats.total_uses, 1);
        assert_eq!(stats.total_chars_saved, 1_000);
        assert!((stats.estimated_minutes_saved - 4.0).abs() < 1e-6);

        reset_vault_stats_in_state(&state).expect("reset stats");
        let after_reset = get_vault_stats_in_state(&state).expect("stats after reset");
        assert_eq!(after_reset.total_uses, 0);
        assert_eq!(after_reset.total_chars_saved, 0);
        {
            let search = state.search.read().unwrap();
            let freq = search.search_hot_path_filtered(
                "",
                20,
                &SearchFilter {
                    frequent_only: true,
                    ..Default::default()
                },
            );
            assert!(
                freq.is_empty(),
                "reset_vault_stats must clear in-memory use_count immediately"
            );
        }

        // 3. Export & restore JSON backup (skip / rename / overwrite)
        let backup_json = export_vault_backup_in_state(&state).expect("export backup");
        let rep_skip =
            import_vault_backup_in_state(&state, &backup_json, "skip").expect("restore skip");
        assert_eq!(rep_skip.skipped, 12);
        assert_eq!(rep_skip.imported, 0);

        let rep_rename =
            import_vault_backup_in_state(&state, &backup_json, "rename").expect("restore rename");
        assert_eq!(rep_rename.renamed, 12);
        assert_eq!(state.snapshot().summaries.len(), 24);

        assert!(import_vault_backup_in_state(&state, &backup_json, "invalid-policy").is_err());

        // 4. Prompt health linter resolves vault `@include`, dangling includes, undeclared vars & secrets
        let report = lint_prompt_health_in_state(
            &state,
            "lint-demo",
            "@include(no-ai-slop)\n@include(does-not-exist)\nReview {{ target_code }} with key sk-proj-1234567890abcdefghijklmnop",
            &[],
        );
        assert_eq!(report.resolved_includes, vec!["no-ai-slop".to_string()]);
        assert_eq!(report.dangling_includes, vec!["does-not-exist".to_string()]);
        assert_eq!(report.undeclared_vars, vec!["target_code".to_string()]);
        assert_eq!(report.cost_estimates.len(), 5);
        assert!(report.score < 50);
    }

    #[test]
    fn llm_run_cancellation_guard_and_per_model_arena_isolation() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        // Cancel unknown run returns false
        assert!(!state.cancel_llm_run("missing-run"));

        {
            let (rx, _guard) = state.register_llm_run("run-42".to_string());
            assert!(!*rx.borrow());
            assert!(state.cancel_llm_run("run-42"));
            assert!(*rx.borrow());
        }
        // RAII Drop guard cleans up active_llm_runs automatically
        assert!(!state.cancel_llm_run("run-42"));

        // Per-model fault isolation: DeepSeek keyring Err + Claude missing key MUST NOT fail Ollama or GPT-4.1 mini
        struct PartialFlakyStore;
        impl SecretStore for PartialFlakyStore {
            fn set_secret(&self, _account: &str, _secret: &str) -> Result<(), SecurityError> {
                Ok(())
            }
            fn get_secret(&self, account: &str) -> Result<Option<String>, SecurityError> {
                match account {
                    "provider:deepseek" => Err(SecurityError::Keyring("keyring locked".into())),
                    "provider:openai" => Ok(Some("sk-valid-openai".into())),
                    _ => Ok(None),
                }
            }
            fn delete_secret(&self, _account: &str) -> Result<(), SecurityError> {
                Ok(())
            }
        }

        let slots = prepare_arena_slots(
            &PartialFlakyStore,
            &[
                "deepseek-chat".into(),
                "claude-sonnet-4-5".into(),
                "gpt-4.1-mini".into(),
                "qwen2.5:7b".into(),
            ],
            "hello",
            None,
        );
        assert_eq!(slots.len(), 4);
        assert!(matches!(
            slots[0],
            PreparedArenaSlot::Failed { index: 0, .. }
        ));
        assert!(matches!(
            slots[1],
            PreparedArenaSlot::Failed { index: 1, .. }
        ));
        assert!(matches!(
            slots[2],
            PreparedArenaSlot::Ready { index: 2, .. }
        ));
        assert!(matches!(
            slots[3],
            PreparedArenaSlot::Ready { index: 3, .. }
        ));
    }

    #[test]
    fn github_pack_case_insensitive_matching_and_reinstall_without_self_collision() {
        // Mixed-case GitHub owner/repo in download_url MUST match case-insensitively (#41 Med#5)
        let mixed_case_entry = serde_json::json!({
            "type": "file",
            "name": "reviewer.md",
            "download_url": "https://raw.githubusercontent.com/OctoCat/Awesome-Prompts/main/reviewer.md"
        });
        assert!(validate_pack_entry("octocat", "awesome-prompts", &mixed_case_entry).is_some());

        // Reinstalling the same pack MUST exclude existing cards in `packs/octocat-prompts` from `used_ids`
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");
        let pack_file = state.vault_dir.join("packs/octocat-prompts/architect.md");
        fs::create_dir_all(pack_file.parent().unwrap()).unwrap();
        let raw_md = "---\nid: pack-architect\ntitle: Pack Architect\nkind: prompt\n---\n\nDesign {{ system }}\n";
        fs::write(&pack_file, raw_md).unwrap();
        state.sync_from_disk().expect("sync installed pack");

        let snap = state.snapshot();
        let mut used = collect_used_ids_excluding_pack(&state.vault_dir, &snap, "octocat-prompts");
        assert!(
            !used.contains("pack-architect"),
            "existing card in same pack must be excluded to avoid self-collision on reinstall"
        );
        assert!(
            used.contains("code-review"),
            "non-pack vault cards must remain protected from collision"
        );

        let (doc, _) =
            sanitize_pack_doc("octocat", "prompts", &pack_file, raw_md, &mut used).unwrap();
        assert_eq!(
            doc.frontmatter.id, "pack-architect",
            "reinstalling same pack must keep original card ID"
        );
    }

    #[test]
    fn pure_rust_base64_and_hardened_binary_file_export() {
        // Pure-Rust Base64 decoding (standard, data URI, whitespace, padding)
        assert_eq!(
            decode_base64_bounded("SGVsbG8gSW5rYW50IQ==", 1024).unwrap(),
            b"Hello Inkant!"
        );
        assert_eq!(
            decode_base64_bounded("data:image/png;base64,iVBORw0K", 1024).unwrap(),
            vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A]
        );
        assert!(decode_base64_bounded("not!valid!base64", 1024).is_err());
        assert!(decode_base64_bounded("AAAA", 2).is_err());

        // Filename sanitization blocks traversal, reserved names, hidden files, executables
        assert_eq!(
            sanitize_export_filename("inkant-code-review@2x.png", "image/png").unwrap(),
            "inkant-code-review@2x.png"
        );
        assert_eq!(
            sanitize_export_filename("inkant-backup", "application/json;charset=utf-8").unwrap(),
            "inkant-backup.json"
        );
        for bad in [
            "../evil.png",
            "sub/evil.png",
            "CON.png",
            "CON .png",
            "NUL.json",
            "NUL   .json",
            "PRN..png",
            "foo .png",
            ".hidden.png",
            "payload.exe",
            "run.sh",
            "file:ads.png",
            "",
        ] {
            assert!(
                sanitize_export_filename(bad, "image/png").is_err(),
                "expected export filename rejection: {bad}"
            );
        }

        let dir = tempdir().expect("tempdir");
        let p1 = save_binary_file_to_dir(dir.path(), "inkant-card@2x.png", "SGVsbG8=", "image/png")
            .expect("save first file");
        let p2 = save_binary_file_to_dir(dir.path(), "inkant-card@2x.png", "V29ybGQ=", "image/png")
            .expect("save second non-colliding file");
        assert_ne!(p1, p2);
        assert_eq!(fs::read(&p1).unwrap(), b"Hello");
        assert_eq!(fs::read(&p2).unwrap(), b"World");

        // Fallback export directory MUST live under hidden `.inkant/exports` so exporting `.md`
        // NEVER pollutes `load_vault` or gets re-ingested by `VaultWatcher` (#55 P1-2).
        let vault_path = dir.path().join("vault");
        let state = AppState::from_vault_dir(vault_path.clone()).expect("init state");
        let fb_dir = fallback_export_dir(&state.vault_dir);
        assert!(
            fb_dir.ends_with(Path::new(".inkant").join("exports")),
            "fallback dir must be hidden .inkant/exports, got {}",
            fb_dir.display()
        );
        let exported_md = save_binary_file_to_dir(
            &fb_dir,
            "exported-card.md",
            "LS0tCmlkOiBleHBvcnRlZC1jYXJkCnRpdGxlOiBFeHBvcnRlZAotLS0KCmJvZHkK",
            "text/markdown",
        )
        .expect("save fallback md");
        assert!(exported_md.exists());
        assert_eq!(
            load_vault(&state.vault_dir).unwrap().len(),
            12,
            "exported .md in .inkant/exports must NEVER pollute vault asset list"
        );

        // Symlinked ancestor / destination MUST be rejected BEFORE `fs::create_dir_all` creates
        // any subdirectory inside the symlink target (#55 P1-2).
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside-target");
            fs::create_dir_all(&outside).unwrap();
            let sym_dir = dir.path().join("sym-exports");
            std::os::unix::fs::symlink(&outside, &sym_dir).unwrap();

            let nested_through_sym = sym_dir.join("nested-should-not-exist");
            assert!(
                save_binary_file_to_dir(&nested_through_sym, "escape.png", "SGVsbG8=", "image/png")
                    .is_err(),
                "exporting through symlinked ancestor must fail"
            );
            assert!(
                !outside.join("nested-should-not-exist").exists(),
                "verify_no_symlink_ancestors must run BEFORE fs::create_dir_all"
            );
            assert!(
                save_binary_file_to_dir(&sym_dir, "escape.png", "SGVsbG8=", "image/png").is_err(),
                "exporting directly into symlinked dir must fail"
            );
        }
    }

    #[test]
    fn save_asset_star_snapshot_records_auto_starred_milestone_even_on_same_body() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::from_vault_dir(dir.path().join("vault")).expect("init state");

        let original_doc = state
            .snapshot()
            .get("code-review")
            .expect("code-review exists")
            .clone();

        // First regular save
        save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "code-review".into(),
                title: original_doc.frontmatter.title.clone(),
                alias: original_doc.frontmatter.alias.clone(),
                kind: original_doc.frontmatter.kind,
                tags: original_doc.frontmatter.tags.clone(),
                description: original_doc.frontmatter.description.clone(),
                variables: original_doc.frontmatter.variables.clone(),
                body: "STABLE_BODY_V1 {{ code }}".into(),
                pinned: false,
                snapshot_label: None,
                star_snapshot: false,
            },
        )
        .expect("regular save ok");

        // Second save with IDENTICAL body hash + `star_snapshot: true` (Ctrl+Shift+S) MUST
        // still insert a new starred milestone snapshot with the provided label (#54 P2-3).
        save_asset_in_state(
            &state,
            SaveAssetPayload {
                id: "code-review".into(),
                title: original_doc.frontmatter.title,
                alias: original_doc.frontmatter.alias,
                kind: original_doc.frontmatter.kind,
                tags: original_doc.frontmatter.tags,
                description: original_doc.frontmatter.description,
                variables: original_doc.frontmatter.variables,
                body: "STABLE_BODY_V1 {{ code }}".into(),
                pinned: false,
                snapshot_label: Some("v1.0 稳定版".into()),
                star_snapshot: true,
            },
        )
        .expect("milestone save ok");

        let conn = state.db.lock().unwrap();
        let snaps = list_snapshots(&conn, "code-review").unwrap();
        let milestone = snaps
            .iter()
            .find(|s| s.label.as_deref() == Some("v1.0 稳定版"))
            .expect("milestone snapshot must be recorded even with unchanged body hash");
        assert!(
            milestone.starred,
            "milestone snapshot recorded with star_snapshot=true must be starred"
        );
        assert_eq!(milestone.body, "STABLE_BODY_V1 {{ code }}");
    }

    #[test]
    fn git_repo_validation_cache_and_deferred_warmup_work_cleanly() {
        let dir = tempdir().expect("tempdir");
        let vault_path = dir.path().join("vault");
        let state = AppState::from_vault_dir_deferred(vault_path).expect("deferred init");
        // Hot-path search works immediately before background warmup!
        {
            let search = state.search.read().unwrap();
            assert!(!search.search_hot_path("cr", 5).is_empty());
        }
        // Background warmup populates SQLite FTS5 & warms Jieba
        let synced = state.run_background_warmup().expect("warmup ok");
        assert_eq!(synced, 12);
        {
            let conn = state.db.lock().unwrap();
            let search = state.search.read().unwrap();
            let hits = search.search_hybrid(&conn, "高危缺陷", 5).unwrap();
            assert!(!hits.is_empty());
        }

        // Hotkey status round-trips cleanly
        state.set_hotkey_status(false, Some("Alt+Space busy".into()));
        assert_eq!(
            state.get_hotkey_status(),
            (false, Some("Alt+Space busy".into()))
        );

        // Non-Git directory MUST be rejected cleanly by `refresh_git_context` (#41 High#3)
        let non_git = dir.path().join("plain-dir");
        fs::create_dir_all(&non_git).unwrap();
        assert!(state.refresh_git_context(&non_git).is_err());

        // Real temporary Git repo returns full diff, caches within 1.5s, and renders SSTI-safely
        let repo = dir.path().join("demo-repo");
        fs::create_dir_all(&repo).unwrap();
        let git_ok = Command::new("git")
            .args(["-C"])
            .arg(&repo)
            .args(["init", "-b", "main"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if git_ok {
            let _ = Command::new("git")
                .args(["-C"])
                .arg(&repo)
                .args(["config", "user.email", "test@inkant.dev"])
                .status();
            let _ = Command::new("git")
                .args(["-C"])
                .arg(&repo)
                .args(["config", "user.name", "Inkant Test"])
                .status();
            fs::write(repo.join("lib.rs"), "pub fn v() -> i32 { 1 }\n").unwrap();
            let _ = Command::new("git")
                .args(["-C"])
                .arg(&repo)
                .args(["add", "."])
                .status();
            let _ = Command::new("git")
                .args(["-C"])
                .arg(&repo)
                .args(["commit", "-m", "init"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            // Inject SSTI-looking line in diff to prove cached injection is SSTI-proof!
            fs::write(
                repo.join("lib.rs"),
                "pub fn v() -> i32 { 2 } // {{ 7 * 7 }}\n",
            )
            .unwrap();

            let (branch, diff) = state.refresh_git_context(&repo).expect("git repo ok");
            assert_eq!(branch, "main");
            assert!(diff.contains("{{ 7 * 7 }}"));
            assert_eq!(state.git_cache.lock().unwrap().len(), 1);

            let rendered = render_prompt_in_state(
                &state,
                "git-test",
                "Branch={{ git.branch }}\nDiff:\n{{ git.diff }}",
                HashMap::new(),
                None,
                Some(repo.to_string_lossy().into_owned()),
                None,
            )
            .expect("cached git render ok");
            assert!(rendered.rendered.contains("Branch=main"));
            assert!(
                rendered.rendered.contains("{{ 7 * 7 }}"),
                "git diff must stay literal (SSTI-safe): {}",
                rendered.rendered
            );
            assert!(!rendered.rendered.contains("49"));
        }
    }
}
