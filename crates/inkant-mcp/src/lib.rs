//! Official `rmcp` 3.17 local MCP Server for Inkant:
//! - Resident shared `Arc<McpState>` engine:
//!   * In-memory `VaultSnapshot` (`Vec<PromptDoc>` + O(1) ID index + resident `SearchEngine`)
//!   * Persistent SQLite WAL shadow cache connection (`Arc<Mutex<Option<Connection>>>`)
//!   * Background `VaultWatcher` incremental sync (only refreshes on external disk changes)
//!   * Non-blocking fire-and-forget usage recording channel (`tokio::sync::mpsc::unbounded_channel`)
//! - `stdio` transport (`serve_stdio`) for Claude Code / Cursor / Antigravity / Cherry Studio
//! - Hardened loopback-only (`127.0.0.1` / `[::1]`) Streamable HTTP transport:
//!   * Strict `Host` & `Origin` loopback validation (DNS Rebinding & CSRF protection -> 403)
//!   * Mandatory >=32-byte constant-time Bearer token auth (401)
//!   * 1 MiB request body limit (413)
//! - Exposes Prompts (`prompts/list`, `prompts/get`), Tools (`search_prompts`, `load_skill`,
//!   `capture_prompt`), and Resources (`prompt://<id>`, `persona://<id>`, `skill://<id>`, `rule://<id>`).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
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
use inkant_core::watcher::VaultWatcher;
use inkant_core::{
    AssetFrontmatter, AssetKind, PromptDoc, load_vault, open_shadow_cache, record_asset_usage,
    validate_asset_id, write_atomic_with_hash,
};
use inkant_search::{SearchEngine, SearchHit, search_hot_path};
use inkant_template::{RenderContext, render_fast};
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
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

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
            "Search the user's local Inkant prompt & skill vault (supports English, Chinese, and Pinyin initials).",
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

/// Lists all vault documents as compact MCP prompt descriptors.
pub fn list_prompts(docs: &[PromptDoc]) -> Vec<McpPromptDescriptor> {
    docs.iter()
        .map(|d| McpPromptDescriptor {
            name: d.frontmatter.id.clone(),
            title: d.frontmatter.title.clone(),
            description: d.frontmatter.description.clone(),
            arguments: d
                .frontmatter
                .variables
                .iter()
                .map(|v| v.name.clone())
                .collect(),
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

/// Immutable in-memory snapshot of the vault documents, O(1) ID lookup maps,
/// and pre-warmed hot search index.
#[derive(Debug)]
struct VaultSnapshot {
    docs: Vec<PromptDoc>,
    by_id: HashMap<String, usize>,
    by_id_lower: HashMap<String, usize>,
    search: SearchEngine,
}

impl VaultSnapshot {
    fn from_docs(docs: Vec<PromptDoc>) -> Self {
        let mut by_id = HashMap::with_capacity(docs.len());
        let mut by_id_lower = HashMap::with_capacity(docs.len());
        for (idx, doc) in docs.iter().enumerate() {
            by_id.insert(doc.frontmatter.id.clone(), idx);
            by_id_lower.insert(doc.frontmatter.id.to_ascii_lowercase(), idx);
        }
        let search = SearchEngine::from_docs(&docs);
        Self {
            docs,
            by_id,
            by_id_lower,
            search,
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

    fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let mut hits = self.search.search_hot_path(query, limit);
        let trimmed = query.trim();
        if hits.len() < limit && !trimmed.is_empty() {
            let needle = trimmed.to_lowercase();
            let remaining = limit - hits.len();
            let mut extra = Vec::with_capacity(remaining);
            {
                let seen: HashSet<&str> = hits.iter().map(|h| h.id.as_str()).collect();
                for doc in &self.docs {
                    if extra.len() >= remaining {
                        break;
                    }
                    if seen.contains(doc.frontmatter.id.as_str()) {
                        continue;
                    }
                    if doc.body.to_lowercase().contains(&needle) {
                        extra.push(SearchHit {
                            id: doc.frontmatter.id.clone(),
                            title: doc.frontmatter.title.clone(),
                            alias: doc.frontmatter.alias.clone(),
                            kind: doc.frontmatter.kind,
                            tags: doc.frontmatter.tags.clone(),
                            score: 1_000,
                            title_highlights: Vec::new(),
                            matched_fulltext: true,
                        });
                    }
                }
            }
            hits.extend(extra);
        }
        hits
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

enum BgDbOp {
    RecordUse(String),
    UpsertDoc(Box<PromptDoc>),
    SyncDocs(Vec<PromptDoc>),
}

/// Shared resident state for [`InkantMcpServer`] across stdio & multi-session Streamable HTTP.
pub struct McpState {
    vault_dir: PathBuf,
    snapshot: RwLock<Arc<VaultSnapshot>>,
    db: Arc<Mutex<Option<Connection>>>,
    watcher: Mutex<Option<VaultWatcher>>,
    usage_tx: Mutex<Option<mpsc::UnboundedSender<BgDbOp>>>,
    bg_started: AtomicBool,
}

impl std::fmt::Debug for McpState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpState")
            .field("vault_dir", &self.vault_dir)
            .field("bg_started", &self.bg_started.load(Ordering::Relaxed))
            .finish()
    }
}

impl McpState {
    /// Creates a new shared resident MCP state preloaded from `vault_dir`.
    pub fn new(vault_dir: PathBuf) -> Arc<Self> {
        let docs = load_vault(&vault_dir).unwrap_or_default();
        let snapshot = Arc::new(VaultSnapshot::from_docs(docs));
        let state = Arc::new(Self {
            vault_dir,
            snapshot: RwLock::new(snapshot),
            db: Arc::new(Mutex::new(None)),
            watcher: Mutex::new(None),
            usage_tx: Mutex::new(None),
            bg_started: AtomicBool::new(false),
        });
        state.ensure_background_workers();
        state
    }

    /// Starts the persistent SQLite WAL writer task and background `VaultWatcher` sync loop
    /// once a Tokio runtime is available. Uses `Weak<McpState>` for the watcher loop so dropping
    /// the last `InkantMcpServer` cleanly shuts down all background tasks.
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
        *self.usage_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);

        // 1. Single persistent SQLite WAL background worker (zero RPC hot-path blocking).
        let db_arc = Arc::clone(&self.db);
        let db_path = self.vault_dir.join(".inkant").join("cache.db");
        handle.spawn_blocking(move || {
            let mut db_search = SearchEngine::default();
            while let Some(op) = rx.blocking_recv() {
                let mut guard = db_arc.lock().unwrap_or_else(|e| e.into_inner());
                if guard.is_none() {
                    match open_shadow_cache(&db_path) {
                        Ok(conn) => *guard = Some(conn),
                        Err(err) => {
                            tracing::warn!("MCP shadow cache open failed: {err}");
                            continue;
                        }
                    }
                }
                let Some(conn) = guard.as_mut() else {
                    continue;
                };
                match op {
                    BgDbOp::RecordUse(id) => {
                        if let Err(err) = record_asset_usage(conn, &id) {
                            tracing::debug!("MCP record_asset_usage failed for `{id}`: {err}");
                        }
                    }
                    BgDbOp::UpsertDoc(doc) => {
                        if let Err(err) = db_search.upsert_doc(conn, &doc) {
                            tracing::warn!(
                                "MCP SQLite upsert_doc failed for `{}`: {err}",
                                doc.frontmatter.id
                            );
                        }
                    }
                    BgDbOp::SyncDocs(docs) => {
                        if let Err(err) = db_search.sync_index(conn, &docs) {
                            tracing::warn!("MCP SQLite sync_index failed: {err}");
                        }
                    }
                }
            }
        });

        // 2. Background VaultWatcher incremental sync task (only reloads on external disk changes).
        let weak = Arc::downgrade(self);
        handle.spawn(async move {
            let vault_dir = match weak.upgrade() {
                Some(s) => s.vault_dir.clone(),
                None => return,
            };
            if vault_dir.exists() {
                let dir_clone = vault_dir.clone();
                let started = tokio::task::spawn_blocking(move || {
                    VaultWatcher::start(&dir_clone, Duration::from_millis(80))
                })
                .await;
                if let Ok(Ok(watcher)) = started
                    && let Some(state) = weak.upgrade()
                {
                    *state.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(watcher);
                }
            }

            let mut interval = tokio::time::interval(Duration::from_millis(120));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(state) = weak.upgrade() else {
                    break;
                };
                let has_changes = {
                    let guard = state.watcher.lock().unwrap_or_else(|e| e.into_inner());
                    guard.as_ref().is_some_and(|w| !w.drain_events().is_empty())
                };
                if !has_changes {
                    continue;
                }
                let dir = state.vault_dir.clone();
                let reloaded = tokio::task::spawn_blocking(move || load_vault(&dir)).await;
                if let Ok(Ok(docs)) = reloaded {
                    let docs_for_db = docs.clone();
                    let next_snap = Arc::new(VaultSnapshot::from_docs(docs));
                    *state.snapshot.write().unwrap_or_else(|e| e.into_inner()) = next_snap;
                    state.enqueue_db_op(BgDbOp::SyncDocs(docs_for_db));
                }
            }
        });
    }

    fn snapshot(&self) -> Arc<VaultSnapshot> {
        Arc::clone(&self.snapshot.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn enqueue_db_op(&self, op: BgDbOp) {
        if let Some(tx) = self
            .usage_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = tx.send(op);
        }
    }

    fn record_usage_async(self: &Arc<Self>, asset_id: &str) {
        self.ensure_background_workers();
        self.enqueue_db_op(BgDbOp::RecordUse(asset_id.to_string()));
    }

    fn insert_doc_into_snapshot(&self, doc: PromptDoc) {
        let mut guard = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
        let mut docs = guard.docs.clone();
        docs.push(doc);
        docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
        *guard = Arc::new(VaultSnapshot::from_docs(docs));
    }

    fn write_tracked(
        &self,
        target: &Path,
        content: &str,
        hash: String,
    ) -> Result<String, McpError> {
        let watcher_guard = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(watcher) = watcher_guard.as_ref() {
            Ok(watcher.write_atomic_tracked(target, content)?)
        } else {
            Ok(write_atomic_with_hash(target, content, hash)?)
        }
    }
}

/// Live `rmcp 3.17` MCP Server backed by a resident [`McpState`] snapshot,
/// pre-warmed hot search index, background `VaultWatcher`, and persistent SQLite WAL cache.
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
                let args: Vec<PromptArgument> = doc
                    .frontmatter
                    .variables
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
        self.state.record_usage_async(&request.name);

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
                let snapshot = self.state.snapshot();
                let hits = snapshot.search(query, limit);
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
                self.state.record_usage_async(id);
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

                // Refuse silently overwriting an existing asset (case-insensitive) in memory or on disk.
                {
                    let snapshot = self.state.snapshot();
                    if snapshot.contains_id_ci(raw_id) {
                        return Err(RmcpError::invalid_params(
                            format!(
                                "asset `{raw_id}` already exists; capture_prompt refuses to overwrite existing assets"
                            ),
                            None,
                        ));
                    }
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

                let dest = self.state.vault_dir.join(format!("{raw_id}.md"));
                let mut doc = PromptDoc {
                    frontmatter: AssetFrontmatter {
                        id: raw_id.to_string(),
                        title: title.to_string(),
                        alias,
                        kind: AssetKind::Prompt,
                        tags,
                        description: None,
                        variables: Vec::new(),
                    },
                    body: body.to_string(),
                    path: dest.clone(),
                    content_hash: String::new(),
                };
                let md = doc
                    .to_markdown()
                    .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
                let hash = blake3::hash(md.as_bytes()).to_hex().to_string();

                let state_for_write = Arc::clone(&self.state);
                let dest_for_write = dest.clone();
                let md_for_write = md;
                let hash_for_write = hash;
                let written_hash = tokio::task::spawn_blocking(move || -> Result<String, RmcpError> {
                    if dest_for_write.exists() {
                        return Err(RmcpError::invalid_params(
                            format!(
                                "target file `{}` already exists; capture_prompt refuses to overwrite existing files",
                                dest_for_write.display()
                            ),
                            None,
                        ));
                    }
                    state_for_write
                        .write_tracked(&dest_for_write, &md_for_write, hash_for_write)
                        .map_err(|e| RmcpError::internal_error(e.to_string(), None))
                })
                .await
                .map_err(|e| RmcpError::internal_error(format!("capture task failed: {e}"), None))??;

                doc.content_hash = written_hash;
                let doc_for_db = doc.clone();
                self.state.insert_doc_into_snapshot(doc);
                self.state
                    .enqueue_db_op(BgDbOp::UpsertDoc(Box::new(doc_for_db)));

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
/// - Strict loopback `Host` & `Origin` validation (403 on DNS Rebinding / CSRF)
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
    // 1. Strict loopback Host header check (DNS rebinding defense).
    let host_ok = if let Some(host_hdr) = req.headers().get(header::HOST) {
        host_hdr.to_str().ok().is_some_and(is_allowed_host_header)
    } else if let Some(authority) = req.uri().authority() {
        is_allowed_host_header(authority.as_str())
    } else {
        false
    };
    if !host_ok {
        return (
            StatusCode::FORBIDDEN,
            "Forbidden: Host header must be loopback (127.0.0.1, localhost, or [::1])",
        )
            .into_response();
    }

    // 2. Strict loopback Origin check whenever Origin is present (CSRF / DNS rebinding defense).
    if let Some(origin_hdr) = req.headers().get(header::ORIGIN) {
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
        // Allowed Host values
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

        // Rejected Host values (DNS rebinding / non-loopback / malformed)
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

        // Allowed Origin values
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

        // Rejected Origin values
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
}
