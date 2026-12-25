//! Inkant (墨咒) Tauri v2 Desktop Backend:
//! - Dual-window architecture: lightweight resident `spotlight` + lazy/destroyable `studio`
//! - Resident `AppState`: single-copy `VaultSnapshot` (`Vec<AssetSummary>` + O(1) incremental
//!   upsert/remove outside write lock), `RwLock<SearchEngine>`, persistent SQLite WAL connection,
//!   `vault_write_lock` serializing all mutations & syncs, zero-polling blocking `VaultWatcher`
//!   thread (`recv_events_blocking`) emitting `"vault-updated"`, captured foreground window handle,
//!   transient-error-safe BYOK key cache, and globally reused `reqwest::Client`
//! - Zero dependency on `inkant-mcp` (imports MCP client config generator directly from `inkant-core`)
//! - 100% IPC-contract aligned with `apps/desktop/src/lib/bridge.ts`.

mod platform;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use inkant_core::importers::{
    export_rules_one_way, export_skill_one_way, import_cherry_studio_json, import_csv,
    import_obsidian_folder, import_raycast_json,
};
use inkant_core::mcp_config::{McpClientTarget, generate_client_mcp_config};
use inkant_core::presets::seed_starter_vault;
use inkant_core::watcher::{VaultEvent, VaultWatcher};
use inkant_core::{
    AssetFrontmatter, AssetKind, DiffLine, PromptDoc, SelfWriteFilter, SnapshotRecord,
    VariableSpec, is_windows_reserved_name, line_diff, list_snapshots, load_vault,
    open_shadow_cache, record_asset_usage, record_snapshot, set_snapshot_starred,
    validate_asset_id, write_atomic_with_hash,
};
use inkant_llm::{
    ArenaEntryResult, CompletionRequest, CompletionResult, ModelProfile, PolishSuggestion,
    ProviderKind, append_few_shot_example, default_model_profiles, polish_prompt_local, run_arena,
    stream_completion,
};
use inkant_os::{ForegroundWindowInfo, OsDiagnostics, default_spotlight_hotkey, diagnose_os};
use inkant_search::{SearchEngine, SearchHit};
use inkant_security::{
    OsKeyringStore, SecretStore, SensitiveFinding, redact_sensitive_data, scan_sensitive_data,
};
use inkant_template::{
    RenderContext, read_pinned_git_context, render_fast, resolve_variable_specs,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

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

/// Resident desktop backend state shared across all Tauri commands, background `VaultWatcher`,
/// and global shortcut callbacks.
///
/// Strict lock acquisition order: `vault_write_lock` -> `db` -> `search` -> `snapshot`.
/// Leaf locks (`self_writes`, `foreground_window`, `provider_key_cache`) never nest any other lock.
struct AppState {
    vault_dir: PathBuf,
    vault_write_lock: Mutex<()>,
    snapshot: RwLock<Arc<VaultSnapshot>>,
    search: RwLock<SearchEngine>,
    db: Mutex<Connection>,
    self_writes: Mutex<SelfWriteFilter>,
    foreground_window: Mutex<Option<ForegroundWindowInfo>>,
    http_client: reqwest::Client,
    provider_key_cache: RwLock<HashMap<&'static str, bool>>,
}

impl AppState {
    fn from_vault_dir(vault_dir: PathBuf) -> Result<Arc<Self>, String> {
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

        let mut docs = load_vault(&vault_dir).map_err(|e| e.to_string())?;
        if docs.is_empty() {
            if let Err(err) = seed_starter_vault(&vault_dir) {
                tracing::warn!("Failed to seed initial starter vault: {err}");
            } else {
                docs = load_vault(&vault_dir).unwrap_or_default();
            }
        }

        let db_path = meta_dir.join("cache.db");
        let mut conn = open_shadow_cache(&db_path).map_err(|e| e.to_string())?;
        let mut search = SearchEngine::default();
        // Incremental hash-diffed sync at startup (never wipes unchanged FTS5 rows).
        search
            .sync_index(&mut conn, &docs)
            .map_err(|e| e.to_string())?;

        let http_client = reqwest::Client::builder()
            .user_agent("Inkant-Desktop/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(8)
            .build()
            .map_err(|e| format!("failed to build shared HTTP client: {e}"))?;

        let snapshot = Arc::new(VaultSnapshot::from_docs(docs));
        Ok(Arc::new(Self {
            vault_dir,
            vault_write_lock: Mutex::new(()),
            snapshot: RwLock::new(snapshot),
            search: RwLock::new(search),
            db: Mutex::new(conn),
            self_writes: Mutex::new(SelfWriteFilter::default()),
            foreground_window: Mutex::new(None),
            http_client,
            provider_key_cache: RwLock::new(HashMap::new()),
        }))
    }

    fn snapshot(&self) -> Arc<VaultSnapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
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

    /// Records the precomputed Blake3 hash in `self_writes` before atomic disk write so the
    /// zero-polling `VaultWatcher` thread never triggers a redundant self-write sync loop.
    fn write_tracked(&self, target: &Path, content: &str, hash: String) -> Result<String, String> {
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

    fn record_usage_internal(&self, asset_id: &str) -> Result<(), String> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        record_asset_usage(&conn, asset_id).map_err(|e| e.to_string())?;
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
    pub snapshot_label: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GitRepoPreview {
    pub repo_path: String,
    pub branch: String,
    pub diff_bytes: usize,
    pub diff_preview: String,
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
/// - Records snapshot + incrementally upserts SQLite/SearchEngine
/// - Builds new single-copy `VaultSnapshot` via O(1) `with_upserted` OUTSIDE `snapshot.write()`.
fn save_asset_in_state(state: &AppState, payload: SaveAssetPayload) -> Result<PromptDoc, String> {
    validate_asset_id(&payload.id).map_err(|e| e.to_string())?;
    let _write_guard = state
        .vault_write_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let old_snap = state.snapshot();
    let (dest, old_path_to_remove) = if let Some(existing) = old_snap.get_ci(&payload.id) {
        if existing.frontmatter.id != payload.id {
            return Err(format!(
                "Asset ID `{}` collides with existing asset `{}` (case-insensitive)",
                payload.id, existing.frontmatter.id
            ));
        }
        if existing.frontmatter.kind == payload.kind {
            (existing.path.clone(), None)
        } else {
            let migrated = canonical_asset_path(&state.vault_dir, &payload.id, payload.kind);
            let old = if existing.path != migrated {
                Some((existing.path.clone(), existing.frontmatter.kind))
            } else {
                None
            };
            (migrated, old)
        }
    } else {
        (
            canonical_asset_path(&state.vault_dir, &payload.id, payload.kind),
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
        if let Err(err) = record_snapshot(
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

/// Core `delete_asset` implementation with `vault_write_lock` serialization, strict vault
/// containment & symlink escape checks, and O(1) zero-parse snapshot removal.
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

/// Core `render_prompt` implementation using in-memory `VaultSnapshot` and `render_fast`:
/// - Lazy git execution only when the expanded template references `git.`
/// - Community pack cards (living under `vault/packs/`) receive `base_dir: None` so they
///   can NEVER read local files via `{{file:...}}`.
fn render_prompt_in_state(
    state: &AppState,
    id: &str,
    body: &str,
    variables: HashMap<String, String>,
    clipboard: Option<String>,
    pinned_git_repo: Option<String>,
    readable_url_text: Option<String>,
) -> Result<RenderResponse, String> {
    let snap = state.snapshot();
    let is_pack_asset = snap
        .get(id)
        .is_some_and(|doc| is_community_pack_doc(&state.vault_dir, &doc.path));
    let pinned_git_repo_path =
        if body.contains("git.") || body.contains("git[") || body.contains("@include(") {
            pinned_git_repo
                .as_deref()
                .and_then(|raw| expand_user_path(raw).ok())
        } else {
            None
        };
    let ctx = RenderContext {
        variables,
        clipboard,
        pinned_git_repo: pinned_git_repo_path,
        readable_url_text,
        base_dir: if is_pack_asset {
            None
        } else {
            Some(state.vault_dir.clone())
        },
    };
    let out = render_fast(id, body, &ctx, &|slug| {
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
/// - `download_url` strictly starts with `https://raw.githubusercontent.com/{owner}/{repo}/`
///   with valid HTTPS URL, exact host `raw.githubusercontent.com`, no credentials, and no `..`.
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
    let expected_prefix = format!("https://raw.githubusercontent.com/{owner}/{repo}/");
    if !download_url.starts_with(&expected_prefix) {
        return None;
    }
    let parsed = url::Url::parse(download_url).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("raw.githubusercontent.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    if parsed
        .path_segments()
        .is_some_and(|mut segs| segs.any(|s| s == ".." || s == "."))
    {
        return None;
    }
    Some((name.to_string(), download_url.to_string()))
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

fn toggle_spotlight_window(app: &AppHandle) {
    let Some(win) = app.get_webview_window("spotlight") else {
        return;
    };
    let visible = win.is_visible().unwrap_or(false);
    if visible {
        let _ = win.hide();
    } else {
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
}

#[tauri::command]
fn get_bootstrap_info(state: State<'_, Arc<AppState>>) -> AppBootstrapInfo {
    AppBootstrapInfo {
        version: env!("CARGO_PKG_VERSION"),
        os: std::env::consts::OS,
        default_hotkey: default_spotlight_hotkey(),
        vault_path: state.vault_dir.to_string_lossy().into_owned(),
        diagnostics: diagnose_os(),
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
) -> Result<Vec<SearchHit>, String> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        if query.trim().is_empty() {
            let search = state.search.read().unwrap_or_else(|e| e.into_inner());
            return Ok(search.search_hot_path("", 40));
        }
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let search = state.search.read().unwrap_or_else(|e| e.into_inner());
        search
            .search_hybrid(&conn, &query, 40)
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
    tokio::task::spawn_blocking(move || state.record_usage_internal(&asset_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn paste_and_hide(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    text: String,
    asset_id: Option<String>,
) -> Result<(), String> {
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

    tokio::task::spawn_blocking(move || -> Result<(), String> {
        if let Some(ref id) = asset_id
            && !id.trim().is_empty()
            && let Err(err) = state_arc.record_usage_internal(id)
        {
            tracing::debug!("paste_and_hide record_use skipped for `{id}`: {err}");
        }
        let outcome = platform::perform_os_paste(&text, fg.as_ref())?;
        tracing::debug!("paste_and_hide completed with outcome={outcome:?}");
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn read_clipboard_text() -> Result<Option<String>, String> {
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
async fn read_git_repo_info(repo_path: String) -> Result<GitRepoPreview, String> {
    let resolved = expand_user_path(&repo_path)?;
    tokio::task::spawn_blocking(move || {
        if !resolved.is_dir() {
            return Err(format!(
                "Git repository directory does not exist: {}",
                resolved.display()
            ));
        }
        let (branch, diff) = read_pinned_git_context(&resolved);
        let diff_bytes = diff.len();
        let diff_preview: String = diff.chars().take(1200).collect();
        Ok(GitRepoPreview {
            repo_path: resolved.to_string_lossy().into_owned(),
            branch,
            diff_bytes,
            diff_preview,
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
    let all = default_model_profiles();
    let profiles: Vec<ModelProfile> = unique_ids
        .into_iter()
        .filter_map(|id| all.iter().find(|m| m.id == id).cloned())
        .collect();

    let resolved: Vec<(ModelProfile, Option<String>)> = tokio::task::spawn_blocking(move || {
        let store = OsKeyringStore;
        let mut out = Vec::with_capacity(profiles.len());
        for profile in profiles {
            let api_key = if profile.provider.requires_api_key() {
                store
                    .get_secret(profile.provider.keyring_account())
                    .map_err(|e| e.to_string())?
            } else {
                None
            };
            out.push((profile, api_key));
        }
        Ok::<_, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;

    let requests: Vec<CompletionRequest> = resolved
        .into_iter()
        .map(|(model, api_key)| CompletionRequest {
            model,
            api_key,
            system_prompt: system_prompt.clone(),
            user_prompt: user_prompt.clone(),
            temperature: Some(0.3),
        })
        .collect();
    Ok(run_arena(requests).await)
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
        let _ = state.sync_from_disk_locked()?;
        Ok(created.len())
    })
    .await
    .map_err(|e| e.to_string())??;

    let _ = app.emit("vault-updated", ());
    Ok(count)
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
    let client = state.http_client.clone();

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
        return Ok(0);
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
        let pack_dir = state_arc
            .vault_dir
            .join("packs")
            .join(format!("{owner}-{repo}"));
        let mut used_ids: HashSet<String> = {
            let snap = state_arc.snapshot();
            snap.summaries
                .iter()
                .map(|s| s.doc.frontmatter.id.to_ascii_lowercase())
                .collect()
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
#[tauri::command]
fn open_studio_window(app: AppHandle, asset_id: Option<String>) -> Result<(), String> {
    let clean_id = asset_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && validate_asset_id(s).is_ok())
        .map(str::to_string);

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
}

/// Closes the lazy Studio window (reclaiming its WebView memory) and focuses Spotlight.
#[tauri::command]
fn close_studio_and_focus_spotlight(app: AppHandle) -> Result<(), String> {
    if let Some(studio) = app.get_webview_window("studio") {
        let _ = studio.close();
    }
    if let Some(spotlight) = app.get_webview_window("spotlight") {
        let _ = spotlight.unminimize();
        let _ = spotlight.show();
        let _ = spotlight.set_focus();
        let _ = spotlight.emit("spotlight-shown", ());
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let handle = app.handle();
            let vault_dir = resolve_persistent_vault_dir(handle);
            let state = AppState::from_vault_dir(vault_dir)
                .map_err(|e| std::io::Error::other(format!("Inkant vault init failed: {e}")))?;
            app.manage(Arc::clone(&state));

            // Apply Windows Spotlight tool-window styling (`WS_EX_TOOLWINDOW`, clear `WS_EX_APPWINDOW`).
            if let Some(spotlight) = app.get_webview_window("spotlight") {
                platform::apply_spotlight_window_style(&spotlight);
            }

            // Register global shortcut `Alt+Space` with graceful degradation if unavailable.
            if let Err(err) = app.global_shortcut().on_shortcut(
                default_spotlight_hotkey(),
                |app_handle, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        toggle_spotlight_window(app_handle);
                    }
                },
            ) {
                tracing::warn!(
                    "Global shortcut `{}` registration skipped: {err}",
                    default_spotlight_hotkey()
                );
            }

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
            list_model_profiles_cmd,
            save_provider_key,
            polish_prompt_cmd,
            run_quick_completion_cmd,
            run_model_arena_cmd,
            append_few_shot_cmd,
            generate_mcp_config_cmd,
            export_skill_cmd,
            export_rules_cmd,
            import_assets_cmd,
            install_github_pack_cmd,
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
                snapshot_label: Some("v2".to_string()),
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
                snapshot_label: None,
            },
        )
        .expect("migrate kind");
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
                    snapshot_label: None,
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
                    snapshot_label: None,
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
}
