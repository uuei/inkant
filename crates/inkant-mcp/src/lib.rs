//! Official `rmcp` 3.17 local MCP Server for Inkant:
//! - Resident shared `Arc<McpState>` engine:
//!   * Immutable in-memory `VaultSnapshot` (`Vec<PromptDoc>` + O(1) ID indices)
//!   * Separate resident `RwLock<SearchEngine>` with O(1) `upsert_doc` & `record_local_use`
//!   * Persistent SQLite WAL read-write background worker (initial `sync_index` on boot +
//!     non-blocking fire-and-forget `record_use` over `tokio::sync::mpsc::unbounded_channel`)
//!   * Dedicated persistent read-only WAL SQLite connection for `search_fts5` multi-word body
//!     recall inside `spawn_blocking` (zero O(N) `to_lowercase()` scans, zero Tokio worker blocking)
//!   * Zero-polling blocking `VaultWatcher` thread (`recv_events_blocking`) paired with Blake3
//!     `SelfWriteFilter` & `vault_write_lock` serialization (eliminating stale-snapshot & TOCTOU races)
//! - `stdio` transport (`serve_stdio`) for Claude Code / Cursor / Antigravity / Cherry Studio
//! - Hardened loopback-only (`127.0.0.1` / `[::1]`) Streamable HTTP transport:
//!   * Strict `Host` & `Origin` loopback validation (`get_all`, rejecting multi-Origin & DNS Rebinding -> 403)
//!   * Mandatory >=32-byte constant-time Bearer token auth (401)
//!   * 1 MiB request body limit (413)
//! - Exposes Prompts (`prompts/list`, `prompts/get`), Tools (`search_prompts`, `load_skill`,
//!   `capture_prompt`), and Resources (`prompt://<id>`, `persona://<id>`, `skill://<id>`, `rule://<id>`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use inkant_core::watcher::{VaultEvent, VaultWatcher};
use inkant_core::{
    AssetFrontmatter, AssetKind, PromptDoc, SelfWriteFilter, load_vault, open_shadow_cache,
    record_asset_usage_with_chars, validate_asset_id,
};
use inkant_search::{SearchEngine, SearchHit, search_fts5, search_hot_path};
use inkant_template::{RenderContext, render_fast, resolve_variable_specs};
use rand::RngExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, JsonObject, ListPromptsResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, Prompt, PromptArgument,
    PromptMessage, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, Role, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::tower::{
    StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{ErrorData as RmcpError, ServerHandler};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Notify, mpsc};

pub use inkant_core::mcp_config::{McpClientTarget, generate_client_mcp_config};

/// Minimum allowed length (in bytes) for an HTTP MCP Bearer token.
pub const MIN_BEARER_TOKEN_LEN: usize = 32;
/// Maximum allowed HTTP request body size for Streamable HTTP MCP (1 MiB).
pub const MAX_HTTP_BODY_BYTES: usize = 1024 * 1024;
/// Maximum allowed Markdown body size for `capture_prompt` (256 KiB).
pub const MAX_CAPTURE_BODY_BYTES: usize = 256 * 1024;
/// Maximum allowed title length for `capture_prompt`.
pub const MAX_CAPTURE_TITLE_BYTES: usize = 512;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("Prompt not found: {0}")]
    PromptNotFound(String),
    #[error("Template render error: {0}")]
    Template(#[from] inkant_template::TemplateError),
    #[error("Insecure bind address rejected (must be loopback 127.0.0.1 or ::1): {0}")]
    InsecureBindAddress(SocketAddr),
    #[error("Weak or invalid Bearer token rejected: {0}")]
    WeakBearerToken(String),
    #[error("Core vault error: {0}")]
    Core(#[from] inkant_core::CoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("MCP runtime error: {0}")]
    Runtime(String),
}

/// Configuration for Inkant's local MCP Server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub bind_addr: SocketAddr,
    pub require_bearer_token: bool,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 38421),
            require_bearer_token: true,
        }
    }
}

impl McpServerConfig {
    /// Rejects non-loopback binds and disabled Bearer token enforcement to prevent
    /// unauthenticated LAN or cross-origin exposure.
    pub fn validate(&self) -> Result<(), McpError> {
        if !self.bind_addr.ip().is_loopback() {
            return Err(McpError::InsecureBindAddress(self.bind_addr));
        }
        if !self.require_bearer_token {
            return Err(McpError::WeakBearerToken(
                "Bearer token authentication is mandatory for Streamable HTTP MCP".to_string(),
            ));
        }
        Ok(())
    }
}

/// Validates that a Bearer token has at least [`MIN_BEARER_TOKEN_LEN`] (32) printable
/// non-whitespace ASCII bytes.
pub fn validate_bearer_token(token: &str) -> Result<(), McpError> {
    if token.len() < MIN_BEARER_TOKEN_LEN {
        return Err(McpError::WeakBearerToken(format!(
            "token length {} is below the minimum {} bytes",
            token.len(),
            MIN_BEARER_TOKEN_LEN
        )));
    }
    if token.bytes().any(|b| b <= b' ' || b >= 0x7f) {
        return Err(McpError::WeakBearerToken(
            "token must contain only printable non-whitespace ASCII characters".to_string(),
        ));
    }
    Ok(())
}

/// Generates a 256-bit cryptographically random hex Bearer token (64 hex chars)
/// for local HTTP MCP mode.
pub fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Cached MCP tool schemas initialized once across the entire process lifetime.
static TOOL_DEFINITIONS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    let search_schema: JsonObject = serde_json::from_value(serde_json::json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "description": "Search keywords, alias, or Chinese pinyin initials (e.g. 'dmsc')" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 }
        },
        "required": ["query"]
    }))
    .expect("valid schema");

    let skill_schema: JsonObject = serde_json::from_value(serde_json::json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "Skill or Rule asset ID (e.g. 'rust-auditor')" }
        },
        "required": ["id"]
    }))
    .expect("valid schema");

    let capture_schema: JsonObject = serde_json::from_value(serde_json::json!({
        "type": "object",
        "properties": {
            "id": { "type": "string", "description": "URL-safe slug ID (1..=64 ASCII [A-Za-z0-9_-], e.g. 'my-prompt')" },
            "title": { "type": "string", "description": "Human-readable prompt title" },
            "body": { "type": "string", "description": "Markdown prompt body (max 256 KiB)" },
            "alias": { "type": "string", "description": "Optional 2-4 char quick alias" },
            "tags": { "type": "array", "items": { "type": "string" } },
            "confirmed": { "type": "boolean", "description": "Must be true after explicit user confirmation" }
        },
        "required": ["id", "title", "body", "confirmed"]
    }))
    .expect("valid schema");

    vec![
        Tool::new(
            "search_prompts",
            "Search the user's local Inkant prompt & skill vault (supports English, Chinese, Pinyin initials, and full-text FTS5).",
            Arc::new(search_schema),
        ),
        Tool::new(
            "load_skill",
            "Load the full instructions of a local Agent Skill (SKILL.md) or Rule by ID.",
            Arc::new(skill_schema),
        ),
        Tool::new(
            "capture_prompt",
            "Save a new curated prompt to the user's local Markdown vault (requires confirmed=true; refuses to overwrite existing IDs).",
            Arc::new(capture_schema),
        ),
    ]
});

/// Metadata summary returned by CLI `mcp-list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPromptDescriptor {
    pub name: String,
    pub title: String,
    pub description: Option<String>,
    pub arguments: Vec<String>,
}

/// Lists all vault documents as compact MCP prompt descriptors, exposing both
/// explicitly declared frontmatter variables and implicit template variables (#41 Med#8).
pub fn list_prompts(docs: &[PromptDoc]) -> Vec<McpPromptDescriptor> {
    docs.iter()
        .map(|d| {
            let specs =
                resolve_variable_specs(d).unwrap_or_else(|_| d.frontmatter.variables.clone());
            McpPromptDescriptor {
                name: d.frontmatter.id.clone(),
                title: d.frontmatter.title.clone(),
                description: d.frontmatter.description.clone(),
                arguments: specs.into_iter().map(|v| v.name).collect(),
            }
        })
        .collect()
}

/// Resolves and renders a prompt with `@include` expansion and safe `render_fast`
/// (`base_dir: None`, so `{{file:...}}` never leaks local files or breaks MiniJinja syntax).
pub fn get_rendered_prompt(
    docs: &[PromptDoc],
    name: &str,
    args: &HashMap<String, String>,
) -> Result<String, McpError> {
    let doc = docs
        .iter()
        .find(|d| d.frontmatter.id == name)
        .ok_or_else(|| McpError::PromptNotFound(name.to_string()))?;
    let ctx = RenderContext {
        variables: args.clone(),
        clipboard: None,
        pinned_git_repo: None,
        readable_url_text: None,
        base_dir: None,
    };
    let out = render_fast(&doc.frontmatter.id, &doc.body, &ctx, &|slug| {
        docs.iter()
            .find(|d| d.frontmatter.id == slug)
            .map(|d| d.body.clone())
    })?;
    Ok(out.text)
}

/// Exposes vault search for stateless callers of MCP tool `search_prompts`.
pub fn search_prompts_tool(docs: &[PromptDoc], query: &str, limit: usize) -> serde_json::Value {
    let hits = search_hot_path(docs, query, limit);
    serde_json::json!({ "hits": hits })
}

/// Immutable in-memory snapshot of the vault documents and O(1) ID lookup maps.
#[derive(Debug)]
struct VaultSnapshot {
    docs: Vec<PromptDoc>,
    by_id: HashMap<String, usize>,
    by_id_lower: HashMap<String, usize>,
}

impl VaultSnapshot {
    fn from_docs(mut docs: Vec<PromptDoc>) -> Self {
        docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
        let mut by_id = HashMap::with_capacity(docs.len());
        let mut by_id_lower = HashMap::with_capacity(docs.len());
        for (idx, doc) in docs.iter().enumerate() {
            by_id.insert(doc.frontmatter.id.clone(), idx);
            by_id_lower.insert(doc.frontmatter.id.to_ascii_lowercase(), idx);
        }
        Self {
            docs,
            by_id,
            by_id_lower,
        }
    }

    /// Builds a new snapshot with `doc` inserted in sorted position without rebuilding `SearchEngine`.
    fn with_inserted(&self, doc: PromptDoc) -> Self {
        let mut docs = self.docs.clone();
        let insert_pos = docs
            .binary_search_by(|d| d.frontmatter.id.cmp(&doc.frontmatter.id))
            .unwrap_or_else(|pos| pos);
        docs.insert(insert_pos, doc);

        let mut by_id = HashMap::with_capacity(docs.len());
        let mut by_id_lower = HashMap::with_capacity(docs.len());
        for (idx, d) in docs.iter().enumerate() {
            by_id.insert(d.frontmatter.id.clone(), idx);
            by_id_lower.insert(d.frontmatter.id.to_ascii_lowercase(), idx);
        }
        Self {
            docs,
            by_id,
            by_id_lower,
        }
    }

    #[inline]
    fn get(&self, id: &str) -> Option<&PromptDoc> {
        self.by_id.get(id).map(|&idx| &self.docs[idx])
    }

    #[inline]
    fn contains_id_ci(&self, id: &str) -> bool {
        self.by_id_lower.contains_key(&id.to_ascii_lowercase())
    }

    fn render_prompt_fast(
        &self,
        doc: &PromptDoc,
        args: HashMap<String, String>,
    ) -> Result<String, McpError> {
        let ctx = RenderContext {
            variables: args,
            clipboard: None,
            pinned_git_repo: None,
            readable_url_text: None,
            base_dir: None,
        };
        let out = render_fast(&doc.frontmatter.id, &doc.body, &ctx, &|slug| {
            self.get(slug).map(|d| d.body.clone())
        })?;
        Ok(out.text)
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

fn open_readonly_wal_connection(db_path: &Path) -> Option<Connection> {
    if !db_path.exists() {
        return None;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    let _ = conn.pragma_update(None, "mmap_size", 67_108_864i64);
    Some(conn)
}

enum BgDbOp {
    InitialSync,
    RecordUse { asset_id: String, chars_saved: u64 },
}

/// Shared resident state for [`InkantMcpServer`] across stdio & multi-session Streamable HTTP.
///
/// Strict lock acquisition order: `vault_write_lock` -> `db` -> `search` -> `snapshot`.
/// Leaf locks (`self_writes`, `read_db`, `usage_tx`) never nest any other lock.
pub struct McpState {
    vault_dir: PathBuf,
    vault_write_lock: Mutex<()>,
    snapshot: RwLock<Arc<VaultSnapshot>>,
    search: RwLock<SearchEngine>,
    self_writes: Mutex<SelfWriteFilter>,
    db: Arc<Mutex<Option<Connection>>>,
    read_db: Arc<Mutex<Option<Connection>>>,
    usage_tx: Mutex<Option<mpsc::UnboundedSender<BgDbOp>>>,
    db_ready: Arc<AtomicBool>,
    db_ready_notify: Arc<Notify>,
    bg_started: AtomicBool,
}

impl std::fmt::Debug for McpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpState")
            .field("vault_dir", &self.vault_dir)
            .field("bg_started", &self.bg_started.load(Ordering::Relaxed))
            .field("db_ready", &self.db_ready.load(Ordering::Relaxed))
            .finish()
    }
}

impl McpState {
    /// Creates a new shared resident MCP state preloaded from `vault_dir`.
    pub fn new(vault_dir: PathBuf) -> Arc<Self> {
        let docs = load_vault(&vault_dir).unwrap_or_default();
        let search = SearchEngine::from_docs(&docs);
        let snapshot = Arc::new(VaultSnapshot::from_docs(docs));
        let state = Arc::new(Self {
            vault_dir,
            vault_write_lock: Mutex::new(()),
            snapshot: RwLock::new(snapshot),
            search: RwLock::new(search),
            self_writes: Mutex::new(SelfWriteFilter::default()),
            db: Arc::new(Mutex::new(None)),
            read_db: Arc::new(Mutex::new(None)),
            usage_tx: Mutex::new(None),
            db_ready: Arc::new(AtomicBool::new(false)),
            db_ready_notify: Arc::new(Notify::new()),
            bg_started: AtomicBool::new(false),
        });
        state.ensure_background_workers();
        state
    }

    fn db_path(&self) -> PathBuf {
        self.vault_dir.join(".inkant").join("cache.db")
    }

    /// Starts the persistent SQLite WAL background worker (immediately enqueuing an incremental
    /// `InitialSync` so `assets` & `assets_fts` are ready before any `RecordUse`) and a
    /// zero-polling blocking `VaultWatcher` thread (`recv_events_blocking`).
    fn ensure_background_workers(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if self
            .bg_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let (tx, mut rx) = mpsc::unbounded_channel::<BgDbOp>();
        let _ = tx.send(BgDbOp::InitialSync);
        *self.usage_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);

        // 1. Single persistent SQLite WAL background writer (strictly FIFO: InitialSync runs first).
        let weak_db_state = Arc::downgrade(self);
        handle.spawn_blocking(move || {
            while let Some(op) = rx.blocking_recv() {
                let Some(state) = weak_db_state.upgrade() else {
                    break;
                };
                match op {
                    BgDbOp::InitialSync => {
                        state.run_initial_db_sync();
                    }
                    BgDbOp::RecordUse {
                        asset_id,
                        chars_saved,
                    } => {
                        state.apply_record_use_blocking(&asset_id, chars_saved);
                    }
                }
            }
        });

        // 2. Zero-polling blocking VaultWatcher thread (wakes only on OS filesystem events).
        let weak_watch_state = Arc::downgrade(self);
        let watch_dir = self.vault_dir.clone();
        let _ = std::thread::Builder::new()
            .name("inkant-mcp-watcher".to_string())
            .spawn(move || {
                if !watch_dir.exists() {
                    return;
                }
                let Ok(watcher) = VaultWatcher::start(&watch_dir, Duration::from_millis(80)) else {
                    return;
                };
                while let Some(events) = watcher.recv_events_blocking() {
                    let Some(state) = weak_watch_state.upgrade() else {
                        break;
                    };
                    if !state.has_external_watch_events(&events) {
                        continue;
                    }
                    state.sync_from_disk_blocking();
                }
            });
    }

    fn run_initial_db_sync(&self) {
        let _write_guard = self
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let db_path = self.db_path();
        let docs = self.snapshot().docs.clone();
        let mut synced_engine = SearchEngine::default();
        let ok = {
            let mut db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if db_guard.is_none() {
                match open_shadow_cache(&db_path) {
                    Ok(conn) => *db_guard = Some(conn),
                    Err(err) => {
                        tracing::warn!("MCP shadow cache open failed: {err}");
                        self.db_ready_notify.notify_waiters();
                        return;
                    }
                }
            }
            if let Some(conn) = db_guard.as_mut() {
                match synced_engine.sync_index(conn, &docs) {
                    Ok(_) => true,
                    Err(err) => {
                        tracing::warn!("MCP initial sync_index failed: {err}");
                        false
                    }
                }
            } else {
                false
            }
        };
        if ok {
            *self.search.write().unwrap_or_else(|e| e.into_inner()) = synced_engine;
            self.db_ready.store(true, Ordering::Release);
        }
        self.db_ready_notify.notify_waiters();
    }

    fn apply_record_use_blocking(&self, asset_id: &str, chars_saved: u64) {
        let db_path = self.db_path();
        let mut db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
        if db_guard.is_none() {
            match open_shadow_cache(&db_path) {
                Ok(conn) => *db_guard = Some(conn),
                Err(err) => {
                    tracing::warn!("MCP shadow cache open failed during record_use: {err}");
                    return;
                }
            }
        }
        if let Some(conn) = db_guard.as_mut()
            && let Err(err) = record_asset_usage_with_chars(conn, asset_id, chars_saved)
        {
            tracing::debug!("MCP record_asset_usage_with_chars failed for `{asset_id}`: {err}");
        }
        let mut search = self.search.write().unwrap_or_else(|e| e.into_inner());
        search.record_local_use(asset_id);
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

    fn sync_from_disk_blocking(&self) {
        let _write_guard = self
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Ok(docs) = load_vault(&self.vault_dir) else {
            return;
        };
        let next_snap = Arc::new(VaultSnapshot::from_docs(docs.clone()));
        let db_path = self.db_path();
        {
            let mut db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if db_guard.is_none()
                && let Ok(conn) = open_shadow_cache(&db_path)
            {
                *db_guard = Some(conn);
            }
            if let Some(conn) = db_guard.as_mut() {
                let mut search = self.search.write().unwrap_or_else(|e| e.into_inner());
                if let Err(err) = search.sync_index(conn, &docs) {
                    tracing::warn!("MCP watcher sync_index failed: {err}");
                } else {
                    self.db_ready.store(true, Ordering::Release);
                    self.db_ready_notify.notify_waiters();
                }
            } else {
                *self.search.write().unwrap_or_else(|e| e.into_inner()) =
                    SearchEngine::from_docs(&docs);
            }
        }
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;
    }

    fn snapshot(&self) -> Arc<VaultSnapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn record_usage_async(self: &Arc<Self>, asset_id: &str, chars_saved: u64) {
        self.ensure_background_workers();
        if let Some(tx) = self
            .usage_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(BgDbOp::RecordUse {
                asset_id: asset_id.to_string(),
                chars_saved,
            });
        }
    }

    /// Hybrid MCP search using unified Reciprocal Rank Fusion (RRF) matching `SearchEngine::search_hybrid` (#41 Opt#5):
    /// 1. Sub-millisecond in-memory hot index (`alias` / Pinyin initials / `nucleo` / tags)
    /// 2. Persistent read-only WAL SQLite FTS5 (`search_fts5`) inside `tokio::task::spawn_blocking`
    /// 3. Single-source-of-truth `SearchEngine::fuse_rrf_hits` so weak fuzzy matches never eclipse exact FTS5 hits.
    async fn search_hybrid_async(self: &Arc<Self>, query: &str, limit: usize) -> Vec<SearchHit> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            let search = self.search.read().unwrap_or_else(|e| e.into_inner());
            return search.search_hot_path("", limit);
        }

        let hot = {
            let search = self.search.read().unwrap_or_else(|e| e.into_inner());
            search.search_hot_path(trimmed, limit.saturating_mul(2))
        };

        // If hot index yielded zero matches on a cold vault whose initial FTS5 sync is still
        // finishing, wait briefly for the initial sync to complete so multi-word body queries
        // get deterministic 100% recall.
        if hot.is_empty() && !self.db_ready.load(Ordering::Acquire) {
            let notified = self.db_ready_notify.notified();
            if !self.db_ready.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(Duration::from_secs(3), notified).await;
            }
        }

        if !self.db_ready.load(Ordering::Acquire) {
            return hot.into_iter().take(limit).collect();
        }

        let read_db = Arc::clone(&self.read_db);
        let db_path = self.db_path();
        let query_owned = trimmed.to_string();
        let fts_limit = limit.saturating_mul(2);
        let fts_hits = tokio::task::spawn_blocking(move || {
            let mut guard = read_db.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = open_readonly_wal_connection(&db_path);
            }
            let Some(conn) = guard.as_ref() else {
                return Vec::new();
            };
            search_fts5(conn, &query_owned, fts_limit).unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        let search = self.search.read().unwrap_or_else(|e| e.into_inner());
        search.fuse_rrf_hits(hot, fts_hits, limit)
    }

    /// Serialized, TOCTOU-free, non-overwriting `capture_prompt` implementation:
    /// - Holds `vault_write_lock` across ID check, `create_new(true)` exclusive file creation,
    ///   O(1) snapshot construction/swap, and O(1) SQLite + `SearchEngine` upsert.
    fn capture_prompt_blocking(
        &self,
        raw_id: &str,
        title: &str,
        body: &str,
        alias: Option<String>,
        tags: Vec<String>,
    ) -> Result<PathBuf, RmcpError> {
        let _write_guard = self
            .vault_write_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let old_snap = self.snapshot();
        if old_snap.contains_id_ci(raw_id) {
            return Err(RmcpError::invalid_params(
                format!(
                    "asset `{raw_id}` already exists; capture_prompt refuses to overwrite existing assets"
                ),
                None,
            ));
        }

        let dest = self.vault_dir.join(format!("{raw_id}.md"));
        let mut doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id: raw_id.to_string(),
                title: title.to_string(),
                alias,
                kind: AssetKind::Prompt,
                tags,
                description: None,
                variables: Vec::new(),
                pinned: false,
            },
            body: body.to_string(),
            path: dest.clone(),
            content_hash: String::new(),
        };
        let md = doc
            .to_markdown()
            .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
        let hash = blake3::hash(md.as_bytes()).to_hex().to_string();

        if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
        }

        let norm_dest = normalize_watch_path(&dest);
        let canon_dest = dest
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| fs::canonicalize(p).ok())
            .map(|p| normalize_watch_path(&p).join(dest.file_name().unwrap_or_default()));

        {
            let mut filter = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
            filter.record(norm_dest.clone(), hash.clone());
            if let Some(ref c) = canon_dest
                && c != &norm_dest
            {
                filter.record(c.clone(), hash.clone());
            }
        }

        // Atomic OS-level non-overwriting file creation (`O_CREAT | O_EXCL`): impossible to clobber.
        let write_res = (|| -> Result<(), std::io::Error> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)?;
            file.write_all(md.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_res {
            let mut filter = self.self_writes.lock().unwrap_or_else(|e| e.into_inner());
            filter.remove(&norm_dest);
            if let Some(ref c) = canon_dest {
                filter.remove(c);
            }
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(RmcpError::invalid_params(
                    format!(
                        "target file `{}` already exists; capture_prompt refuses to overwrite existing files",
                        dest.display()
                    ),
                    None,
                ));
            }
            return Err(RmcpError::internal_error(err.to_string(), None));
        }

        doc.content_hash = hash;

        // O(1) incremental SQLite + SearchEngine hot-index update (never calls `from_docs`).
        let db_path = self.db_path();
        {
            let mut db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if db_guard.is_none()
                && let Ok(conn) = open_shadow_cache(&db_path)
            {
                *db_guard = Some(conn);
            }
            if let Some(conn) = db_guard.as_mut() {
                let mut search = self.search.write().unwrap_or_else(|e| e.into_inner());
                if let Err(err) = search.upsert_doc(conn, &doc) {
                    tracing::warn!(
                        "MCP capture_prompt upsert_doc failed for `{}`: {err}",
                        doc.frontmatter.id
                    );
                }
            }
        }

        // Build new immutable snapshot OUTSIDE `snapshot.write()`, then swap Arc atomically.
        let next_snap = Arc::new(old_snap.with_inserted(doc));
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;

        Ok(dest)
    }
}

/// Live `rmcp 3.17` MCP Server backed by a resident [`McpState`] snapshot,
/// pre-warmed hot search index, zero-polling `VaultWatcher`, and persistent SQLite WAL cache.
#[derive(Debug, Clone)]
pub struct InkantMcpServer {
    state: Arc<McpState>,
}

impl InkantMcpServer {
    pub fn new(vault_dir: impl Into<PathBuf>) -> Self {
        Self {
            state: McpState::new(vault_dir.into()),
        }
    }

    pub fn from_state(state: Arc<McpState>) -> Self {
        Self { state }
    }

    pub fn state(&self) -> &Arc<McpState> {
        &self.state
    }

    fn tool_definitions() -> Vec<Tool> {
        TOOL_DEFINITIONS.clone()
    }
}

fn scheme_to_asset_kind(scheme: &str) -> Option<AssetKind> {
    match scheme {
        "prompt" => Some(AssetKind::Prompt),
        "persona" => Some(AssetKind::Persona),
        "skill" => Some(AssetKind::Skill),
        "rule" => Some(AssetKind::Rule),
        _ => None,
    }
}

impl ServerHandler for InkantMcpServer {
    fn get_info(&self) -> ServerConfig {
        self.state.ensure_background_workers();
        let caps = ServerCapabilities::builder()
            .enable_prompts()
            .enable_tools()
            .enable_resources()
            .build();
        let mut info = ServerConfig::new(caps);
        info.server_info = Implementation::new("inkant", env!("CARGO_PKG_VERSION"));
        info.instructions = Some(
            "Inkant (墨咒) local-first Prompt, Persona & Agent Skill vault. Use prompts/list, search_prompts, or load_skill."
                .to_string(),
        );
        info
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, RmcpError> {
        self.state.ensure_background_workers();
        let snapshot = self.state.snapshot();
        let prompts: Vec<Prompt> = snapshot
            .docs
            .iter()
            .map(|doc| {
                let specs = resolve_variable_specs(doc)
                    .unwrap_or_else(|_| doc.frontmatter.variables.clone());
                let args: Vec<PromptArgument> = specs
                    .iter()
                    .map(|v| {
                        let mut arg = PromptArgument::new(&v.name);
                        arg.title = v.label.clone();
                        arg.required = Some(v.default.is_none());
                        arg
                    })
                    .collect();
                let mut p = Prompt::new(
                    doc.frontmatter.id.clone(),
                    doc.frontmatter.description.clone(),
                    if args.is_empty() { None } else { Some(args) },
                );
                p = p.with_title(doc.frontmatter.title.clone());
                p
            })
            .collect();
        Ok(ListPromptsResult::with_all_items(prompts))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, RmcpError> {
        self.state.ensure_background_workers();
        let snapshot = self.state.snapshot();
        let doc = snapshot.get(&request.name).ok_or_else(|| {
            RmcpError::invalid_params(format!("prompt `{}` not found", request.name), None)
        })?;

        let mut args = HashMap::with_capacity(doc.frontmatter.variables.len() + 4);
        for spec in &doc.frontmatter.variables {
            if let Some(def) = &spec.default {
                args.insert(spec.name.clone(), def.clone());
            }
        }
        if let Some(provided) = request.arguments {
            for (k, v) in provided {
                let s = match v {
                    serde_json::Value::String(st) => st,
                    other => other.to_string(),
                };
                args.insert(k, s);
            }
        }

        let rendered = snapshot
            .render_prompt_fast(doc, args)
            .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
        let description = doc.frontmatter.description.clone();
        let chars_saved = rendered.chars().count() as u64;
        self.state.record_usage_async(&request.name, chars_saved);

        let mut res = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, rendered)]);
        if let Some(desc) = description {
            res = res.with_description(desc);
        }
        Ok(res.into())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, RmcpError> {
        Ok(ListToolsResult::with_all_items(Self::tool_definitions()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, RmcpError> {
        self.state.ensure_background_workers();
        let args = request.arguments.unwrap_or_default();
        match request.name.as_ref() {
            "search_prompts" => {
                let query = args
                    .get("query")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `query` string", None))?;
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.clamp(1, 50) as usize)
                    .unwrap_or(10);
                let hits = self.state.search_hybrid_async(query, limit).await;
                let block = ContentBlock::json(serde_json::json!({ "hits": hits }))?;
                Ok(CallToolResult::success(vec![block]).into())
            }
            "load_skill" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `id` string", None))?;
                let snapshot = self.state.snapshot();
                let doc = snapshot.get(id).ok_or_else(|| {
                    RmcpError::invalid_params(format!("asset `{id}` not found"), None)
                })?;
                if !matches!(doc.frontmatter.kind, AssetKind::Skill | AssetKind::Rule) {
                    return Err(RmcpError::invalid_params(
                        format!(
                            "asset `{id}` has kind `{}`; load_skill only permits `skill` or `rule` assets",
                            doc.frontmatter.kind.as_str()
                        ),
                        None,
                    ));
                }
                let chars_saved = doc.body.chars().count() as u64;
                self.state.record_usage_async(id, chars_saved);
                let block = ContentBlock::json(serde_json::json!({
                    "id": doc.frontmatter.id,
                    "title": doc.frontmatter.title,
                    "kind": doc.frontmatter.kind,
                    "description": doc.frontmatter.description,
                    "body": doc.body
                }))?;
                Ok(CallToolResult::success(vec![block]).into())
            }
            "capture_prompt" => {
                let confirmed = args
                    .get("confirmed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !confirmed {
                    return Err(RmcpError::invalid_params(
                        "capture_prompt requires explicit user confirmation (`confirmed: true`)",
                        None,
                    ));
                }
                let raw_id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `id`", None))?;
                validate_asset_id(raw_id)
                    .map_err(|e| RmcpError::invalid_params(e.to_string(), None))?;

                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| RmcpError::invalid_params("missing non-empty `title`", None))?;
                if title.len() > MAX_CAPTURE_TITLE_BYTES {
                    return Err(RmcpError::invalid_params(
                        format!("`title` exceeds maximum {MAX_CAPTURE_TITLE_BYTES} bytes"),
                        None,
                    ));
                }
                let body = args
                    .get("body")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `body`", None))?;
                if body.len() > MAX_CAPTURE_BODY_BYTES {
                    return Err(RmcpError::invalid_params(
                        format!("`body` exceeds maximum {MAX_CAPTURE_BODY_BYTES} bytes (256 KiB)"),
                        None,
                    ));
                }

                let alias = args
                    .get("alias")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let tags: Vec<String> = args
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .take(32)
                            .collect()
                    })
                    .unwrap_or_default();

                let state = Arc::clone(&self.state);
                let id_owned = raw_id.to_string();
                let title_owned = title.to_string();
                let body_owned = body.to_string();
                let dest = tokio::task::spawn_blocking(move || {
                    state.capture_prompt_blocking(&id_owned, &title_owned, &body_owned, alias, tags)
                })
                .await
                .map_err(|e| {
                    RmcpError::internal_error(format!("capture task failed: {e}"), None)
                })??;

                let block = ContentBlock::json(serde_json::json!({
                    "saved": true,
                    "id": raw_id,
                    "path": dest.to_string_lossy()
                }))?;
                Ok(CallToolResult::success(vec![block]).into())
            }
            other => Err(RmcpError::invalid_params(
                format!("unknown tool `{other}`"),
                None,
            )),
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, RmcpError> {
        self.state.ensure_background_workers();
        let snapshot = self.state.snapshot();
        let resources: Vec<Resource> = snapshot
            .docs
            .iter()
            .map(|doc| {
                let scheme = doc.frontmatter.kind.as_str();
                let uri = format!("{scheme}://{}", doc.frontmatter.id);
                let mut r = Resource::new(uri, doc.frontmatter.id.clone())
                    .with_title(doc.frontmatter.title.clone())
                    .with_mime_type("text/markdown");
                if let Some(desc) = &doc.frontmatter.description {
                    r = r.with_description(desc.clone());
                }
                r
            })
            .collect();
        Ok(ListResourcesResult::with_all_items(resources))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, RmcpError> {
        self.state.ensure_background_workers();
        let (scheme, id) = request.uri.split_once("://").ok_or_else(|| {
            RmcpError::invalid_params(format!("invalid resource URI: {}", request.uri), None)
        })?;
        let expected_kind = scheme_to_asset_kind(scheme).ok_or_else(|| {
            RmcpError::invalid_params(
                format!(
                    "unsupported resource scheme `{scheme}` in `{}` (expected prompt/persona/skill/rule)",
                    request.uri
                ),
                None,
            )
        })?;
        let snapshot = self.state.snapshot();
        let doc = snapshot.get(id).ok_or_else(|| {
            RmcpError::resource_not_found(format!("resource `{}` not found", request.uri), None)
        })?;
        if doc.frontmatter.kind != expected_kind {
            return Err(RmcpError::resource_not_found(
                format!(
                    "resource `{}` scheme `{scheme}` does not match asset kind `{}`",
                    request.uri,
                    doc.frontmatter.kind.as_str()
                ),
                None,
            ));
        }
        let md = doc
            .to_markdown()
            .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
        let contents = ResourceContents::TextResourceContents {
            uri: request.uri,
            mime_type: Some("text/markdown".to_string()),
            text: md,
            meta: None,
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

/// Runs the official `rmcp` MCP server over stdio pipes.
pub async fn serve_stdio(vault_dir: PathBuf) -> Result<(), McpError> {
    let handler = InkantMcpServer::new(vault_dir);
    let running = handler
        .serve(rmcp::transport::io::stdio_pipes())
        .await
        .map_err(|e| McpError::Runtime(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| McpError::Runtime(e.to_string()))?;
    Ok(())
}

/// Returns `true` iff an HTTP `Host` header targets loopback (`127.0.0.1`, `localhost`, or `[::1]`)
/// with an optional valid port, preventing DNS rebinding attacks.
pub fn is_allowed_host_header(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        if addr != "::1" {
            return false;
        }
        return after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    }
    let (host, port_opt) = match trimmed.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (trimmed, None),
    };
    if let Some(port) = port_opt
        && (port.is_empty() || port.parse::<u16>().is_err())
    {
        return false;
    }
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

/// Returns `true` iff an HTTP `Origin` header is an `http`/`https` loopback origin
/// (`127.0.0.1`, `localhost`, or `[::1]`) with no userinfo, path, query, or fragment.
pub fn is_allowed_origin_header(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") || trimmed.ends_with('/') {
        return false;
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || (parsed.path() != "/" && !parsed.path().is_empty())
    {
        return false;
    }
    match parsed.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(v4)) => v4 == Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(v6)) => v6.is_loopback(),
        None => false,
    }
}

/// Builds an Axum router serving `rmcp` Streamable HTTP at `/mcp` protected by:
/// - Mandatory >=32-byte Bearer Token verification (constant-time)
/// - Strict loopback `Host` & `Origin` validation (403 on DNS Rebinding / CSRF / duplicate headers)
/// - 1 MiB request body limit (413)
/// - Single shared `Arc<McpState>` reused across all HTTP sessions.
pub fn build_http_router(vault_dir: PathBuf, bearer_token: String) -> Result<Router, McpError> {
    validate_bearer_token(&bearer_token)?;
    let expected = Arc::new(format!("Bearer {bearer_token}"));
    let shared_server = InkantMcpServer::new(vault_dir);
    let mcp_service = StreamableHttpService::new(
        move || Ok(shared_server.clone()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    Ok(Router::new()
        .nest_service("/mcp", mcp_service)
        .layer(DefaultBodyLimit::max(MAX_HTTP_BODY_BYTES))
        .layer(middleware::from_fn_with_state(expected, guard_http_request)))
}

async fn guard_http_request(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Response {
    // 1. Strict loopback Host header check (rejects non-loopback or duplicate Host headers).
    let mut host_headers = req.headers().get_all(header::HOST).iter();
    let host_ok = match (host_headers.next(), host_headers.next()) {
        (Some(single), None) => single.to_str().ok().is_some_and(is_allowed_host_header),
        (Some(_), Some(_)) => false,
        (None, _) => req
            .uri()
            .authority()
            .is_some_and(|a| is_allowed_host_header(a.as_str())),
    };
    if !host_ok {
        return (
            StatusCode::FORBIDDEN,
            "Forbidden: Host header must be a single loopback host (127.0.0.1, localhost, or [::1])",
        )
            .into_response();
    }

    // 2. Strict loopback Origin check across ALL Origin headers (at most 1 allowed).
    let mut origin_count = 0usize;
    for origin_hdr in req.headers().get_all(header::ORIGIN) {
        origin_count += 1;
        if origin_count > 1 {
            return (
                StatusCode::FORBIDDEN,
                "Forbidden: multiple Origin headers rejected by Inkant MCP",
            )
                .into_response();
        }
        let origin_ok = origin_hdr
            .to_str()
            .ok()
            .is_some_and(is_allowed_origin_header);
        if !origin_ok {
            return (
                StatusCode::FORBIDDEN,
                "Forbidden: non-loopback Origin rejected by Inkant MCP",
            )
                .into_response();
        }
    }

    // 3. Constant-time Bearer token check.
    let authorized = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|provided| constant_time_eq(provided.as_bytes(), expected.as_bytes()));

    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            "Unauthorized: missing or invalid Inkant MCP Bearer token",
        )
            .into_response();
    }

    // 4. Enforce 1 MiB body limit (both via Content-Length fast path and actual streamed bytes).
    if let Some(len) = req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        && len > MAX_HTTP_BODY_BYTES
    {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Payload Too Large: Inkant MCP request exceeds 1 MiB limit",
        )
            .into_response();
    }

    let req = if matches!(*req.method(), Method::POST | Method::PUT | Method::PATCH) {
        let (parts, body) = req.into_parts();
        match to_bytes(body, MAX_HTTP_BODY_BYTES).await {
            Ok(bytes) => Request::from_parts(parts, Body::from(bytes)),
            Err(_) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Payload Too Large: Inkant MCP request exceeds 1 MiB limit",
                )
                    .into_response();
            }
        }
    } else {
        req
    };

    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Binds and serves Streamable HTTP MCP strictly on a loopback address (`127.0.0.1` / `::1`).
pub async fn serve_http(
    vault_dir: PathBuf,
    config: McpServerConfig,
    bearer_token: String,
) -> Result<(), McpError> {
    config.validate()?;
    let router = build_http_router(vault_dir, bearer_token)?;
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    tracing::info!(
        "Inkant MCP Streamable HTTP listening on http://{}/mcp",
        config.bind_addr
    );
    axum::serve(listener, router).await?;
    Ok(())
}

/// Helper to serve an `InkantMcpServer` over an arbitrary async transport (used for Spike B tests).
pub async fn serve_over_io<R, W>(vault_dir: PathBuf, read: R, write: W) -> Result<(), McpError>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let handler = InkantMcpServer::new(vault_dir);
    let running = handler
        .serve((read, write))
        .await
        .map_err(|e| McpError::Runtime(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| McpError::Runtime(e.to_string()))?;
    Ok(())
}

/// Helper verifying vault path validity for `rmcp` diagnostics.
pub fn vault_exists(path: &Path) -> bool {
    path.exists() && path.is_dir()
}

/// Re-export Cow usage cleanly so zero lint warnings occur across feature sets.
pub fn server_banner() -> Cow<'static, str> {
    Cow::Borrowed("inkant-mcp")
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkant_core::presets::seed_starter_vault;
    use tempfile::tempdir;

    #[test]
    fn rejects_non_loopback_http_bind_and_generates_client_config() {
        let bad = McpServerConfig {
            bind_addr: "0.0.0.0:38421".parse().expect("valid addr"),
            require_bearer_token: true,
        };
        assert!(matches!(
            bad.validate(),
            Err(McpError::InsecureBindAddress(_))
        ));

        let no_auth = McpServerConfig {
            bind_addr: "127.0.0.1:38421".parse().expect("valid addr"),
            require_bearer_token: false,
        };
        assert!(matches!(
            no_auth.validate(),
            Err(McpError::WeakBearerToken(_))
        ));
        assert!(McpServerConfig::default().validate().is_ok());

        let token = generate_bearer_token();
        assert_eq!(token.len(), 64);
        assert!(validate_bearer_token(&token).is_ok());
        assert!(matches!(
            validate_bearer_token("short-token"),
            Err(McpError::WeakBearerToken(_))
        ));
        assert!(matches!(
            validate_bearer_token(""),
            Err(McpError::WeakBearerToken(_))
        ));
        assert!(matches!(
            validate_bearer_token("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa with space"),
            Err(McpError::WeakBearerToken(_))
        ));

        let cfg = generate_client_mcp_config(
            McpClientTarget::Cursor,
            "inkant",
            "C:\\Users\\demo\\inkant-vault",
        );
        assert_eq!(cfg["mcpServers"]["inkant"]["command"], "inkant");
    }

    #[test]
    fn validates_loopback_host_and_origin_headers_strictly() {
        for good in [
            "127.0.0.1",
            "127.0.0.1:38421",
            "localhost",
            "localhost:8080",
            "LOCALHOST:38421",
            "[::1]",
            "[::1]:38421",
        ] {
            assert!(
                is_allowed_host_header(good),
                "expected allowed host: {good}"
            );
        }

        for bad in [
            "",
            "evil.example",
            "evil.example:38421",
            "127.0.0.1.evil.example",
            "localhost.evil.example:38421",
            "192.168.1.5:38421",
            "[::ffff:127.0.0.1]:38421",
            "127.0.0.1:99999",
            "127.0.0.1:",
        ] {
            assert!(
                !is_allowed_host_header(bad),
                "expected rejected host: {bad}"
            );
        }

        for good in [
            "http://127.0.0.1",
            "http://127.0.0.1:1420",
            "https://localhost:3000",
            "http://[::1]:38421",
        ] {
            assert!(
                is_allowed_origin_header(good),
                "expected allowed origin: {good}"
            );
        }

        for bad in [
            "",
            "null",
            "https://evil.example",
            "http://localhost.evil.example",
            "http://127.0.0.1:1420/path",
            "http://user:pass@127.0.0.1:1420",
            "file:///etc/passwd",
            "javascript:alert(1)",
        ] {
            assert!(
                !is_allowed_origin_header(bad),
                "expected rejected origin: {bad}"
            );
        }
    }

    #[test]
    fn concurrent_capture_prompt_blocks_toctou_duplicate_overwrites() {
        let dir = tempdir().expect("tempdir");
        seed_starter_vault(dir.path()).expect("seed");
        let state = McpState::new(dir.path().to_path_buf());

        let mut handles = Vec::new();
        for idx in 0..8 {
            let st = Arc::clone(&state);
            handles.push(std::thread::spawn(move || {
                let id = if idx % 2 == 0 {
                    "race-card"
                } else {
                    "RACE-CARD"
                };
                st.capture_prompt_blocking(
                    id,
                    "Race Title",
                    &format!("body-{idx}"),
                    None,
                    vec!["race".to_string()],
                )
            }));
        }

        let mut successes = 0usize;
        for h in handles {
            if h.join().expect("join").is_ok() {
                successes += 1;
            }
        }
        assert_eq!(
            successes, 1,
            "exactly one concurrent capture_prompt may succeed; all others must be rejected"
        );
    }

    #[test]
    fn list_prompts_exposes_implicit_template_variables_without_frontmatter_declaration() {
        let dir = tempdir().expect("tempdir");
        inkant_core::write_atomic(
            &dir.path().join("implicit.md"),
            "---\nid: implicit-card\ntitle: Implicit Vars\n---\n\nTranslate {{ source_text }} into {{ target_lang }} using {{ clipboard }}.\n",
        )
        .unwrap();
        let docs = load_vault(dir.path()).unwrap();
        let prompts = list_prompts(&docs);
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].arguments, vec!["source_text", "target_lang"]);
    }

    #[tokio::test]
    async fn search_hybrid_async_uses_unified_rrf_so_fts_hits_fuse_with_hot_hits() {
        let dir = tempdir().expect("tempdir");
        inkant_core::write_atomic(
            &dir.path().join("fuzzy-only.md"),
            "---\nid: fuzzy-only\ntitle: a-b-c-d-e-f-g\n---\nUnrelated text\n",
        )
        .unwrap();
        inkant_core::write_atomic(
            &dir.path().join("exact-both.md"),
            "---\nid: exact-both\ntitle: Deep Analysis abcd\n---\nDetailed analysis of abcd architecture and abcd internals.\n",
        )
        .unwrap();

        let state = McpState::new(dir.path().to_path_buf());
        // Wait for InitialSync (which cold-loads JIEBA in debug builds) via db_ready_notify
        if !state.db_ready.load(Ordering::Acquire) {
            let notified = state.db_ready_notify.notified();
            if !state.db_ready.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(Duration::from_secs(5), notified).await;
            }
        }
        assert!(state.db_ready.load(Ordering::Acquire));

        let hits = state.search_hybrid_async("abcd", 1).await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "exact-both");
        assert!(hits[0].matched_fulltext);
    }
}
