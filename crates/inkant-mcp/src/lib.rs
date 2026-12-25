//! Official `rmcp` 3.17 local MCP Server for Inkant:
//! - `stdio` transport (`serve_stdio`) for Claude Code / Cursor / Antigravity / Cherry Studio
//! - Loopback-only (`127.0.0.1`) Streamable HTTP transport with mandatory Bearer Token auth
//! - Exposes Prompts (`prompts/list`, `prompts/get`), Tools (`search_prompts`, `load_skill`,
//!   `capture_prompt`), and Resources (`prompt://<id>`, `skill://<id>`)
//! - 1-click JSON configuration generator for major MCP clients.

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use inkant_core::{
    AssetFrontmatter, AssetKind, PromptDoc, load_vault, open_shadow_cache, record_asset_usage,
    write_atomic,
};
use inkant_search::search_hot_path;
use inkant_template::{expand_includes, render_template};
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
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum McpError {
    #[error("Prompt not found: {0}")]
    PromptNotFound(String),
    #[error("Template render error: {0}")]
    Template(#[from] inkant_template::TemplateError),
    #[error("Insecure bind address rejected (must be loopback 127.0.0.1 or ::1): {0}")]
    InsecureBindAddress(SocketAddr),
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
    /// Rejects non-loopback binds to prevent unauthenticated LAN exposure.
    pub fn validate(&self) -> Result<(), McpError> {
        if !self.bind_addr.ip().is_loopback() {
            return Err(McpError::InsecureBindAddress(self.bind_addr));
        }
        Ok(())
    }
}

/// Generates a 256-bit cryptographically random hex Bearer token for local HTTP MCP mode.
pub fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Supported AI client targets for Inkant's 1-click MCP configuration wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum McpClientTarget {
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
    Antigravity,
    CherryStudio,
}

/// Generates ready-to-merge MCP client JSON configuration for `target`.
pub fn generate_client_mcp_config(
    target: McpClientTarget,
    binary_path: &str,
    vault_path: &str,
) -> serde_json::Value {
    let entry = serde_json::json!({
        "command": binary_path,
        "args": ["mcp", "--stdio", "--vault", vault_path]
    });
    match target {
        McpClientTarget::ClaudeDesktop
        | McpClientTarget::ClaudeCode
        | McpClientTarget::Cursor
        | McpClientTarget::Antigravity
        | McpClientTarget::CherryStudio => serde_json::json!({
            "mcpServers": {
                "inkant": entry
            }
        }),
    }
}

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

/// Resolves and renders a prompt with `@include` expansion for `prompts/get`.
pub fn get_rendered_prompt(
    docs: &[PromptDoc],
    name: &str,
    args: &HashMap<String, String>,
) -> Result<String, McpError> {
    let doc = docs
        .iter()
        .find(|d| d.frontmatter.id == name)
        .ok_or_else(|| McpError::PromptNotFound(name.to_string()))?;
    let expanded = expand_includes(&doc.frontmatter.id, &doc.body, &|slug| {
        docs.iter()
            .find(|d| d.frontmatter.id == slug)
            .map(|d| d.body.clone())
    })?;
    Ok(render_template(&expanded, args)?)
}

/// Exposes vault search for MCP tool `search_prompts`.
pub fn search_prompts_tool(docs: &[PromptDoc], query: &str, limit: usize) -> serde_json::Value {
    let hits = search_hot_path(docs, query, limit);
    serde_json::json!({ "hits": hits })
}

/// Live `rmcp 3.17` MCP Server backed directly by a local Inkant Markdown vault
/// and its concurrent SQLite WAL shadow cache.
#[derive(Debug, Clone)]
pub struct InkantMcpServer {
    vault_dir: Arc<PathBuf>,
}

impl InkantMcpServer {
    pub fn new(vault_dir: impl Into<PathBuf>) -> Self {
        Self {
            vault_dir: Arc::new(vault_dir.into()),
        }
    }

    fn load_docs(&self) -> Result<Vec<PromptDoc>, RmcpError> {
        load_vault(&self.vault_dir)
            .map_err(|e| RmcpError::internal_error(format!("vault load failed: {e}"), None))
    }

    fn record_usage_best_effort(&self, asset_id: &str) {
        let db_path = self.vault_dir.join(".inkant").join("cache.db");
        if let Ok(conn) = open_shadow_cache(&db_path) {
            let _ = record_asset_usage(&conn, asset_id);
        }
    }

    fn tool_definitions() -> Vec<Tool> {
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
                "id": { "type": "string", "description": "URL-safe slug ID (e.g. 'my-prompt')" },
                "title": { "type": "string", "description": "Human-readable prompt title" },
                "body": { "type": "string", "description": "Markdown prompt body" },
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
                "Save a curated prompt back to the user's local Markdown vault (requires confirmed=true).",
                Arc::new(capture_schema),
            ),
        ]
    }
}

impl ServerHandler for InkantMcpServer {
    fn get_info(&self) -> ServerConfig {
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
        let docs = self.load_docs()?;
        let prompts: Vec<Prompt> = docs
            .into_iter()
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
                    doc.frontmatter.id,
                    doc.frontmatter.description,
                    if args.is_empty() { None } else { Some(args) },
                );
                p = p.with_title(doc.frontmatter.title);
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
        let docs = self.load_docs()?;
        let doc = docs
            .iter()
            .find(|d| d.frontmatter.id == request.name)
            .ok_or_else(|| {
                RmcpError::invalid_params(format!("prompt `{}` not found", request.name), None)
            })?;

        let mut args = HashMap::new();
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

        let rendered = get_rendered_prompt(&docs, &request.name, &args)
            .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
        self.record_usage_best_effort(&request.name);

        let mut res = GetPromptResult::new(vec![PromptMessage::new_text(Role::User, rendered)]);
        if let Some(desc) = &doc.frontmatter.description {
            res = res.with_description(desc.clone());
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
                let docs = self.load_docs()?;
                let payload = search_prompts_tool(&docs, query, limit);
                let block = ContentBlock::json(payload)?;
                Ok(CallToolResult::success(vec![block]).into())
            }
            "load_skill" => {
                let id = args
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `id` string", None))?;
                let docs = self.load_docs()?;
                let doc = docs
                    .iter()
                    .find(|d| d.frontmatter.id == id)
                    .ok_or_else(|| {
                        RmcpError::invalid_params(format!("asset `{id}` not found"), None)
                    })?;
                self.record_usage_best_effort(id);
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
                if !raw_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    || raw_id.is_empty()
                {
                    return Err(RmcpError::invalid_params(
                        "id must contain only ASCII letters, digits, '-' or '_'",
                        None,
                    ));
                }
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `title`", None))?;
                let body = args
                    .get("body")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| RmcpError::invalid_params("missing `body`", None))?;
                let alias = args
                    .get("alias")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let tags: Vec<String> = args
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();

                let doc = PromptDoc {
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
                    path: self.vault_dir.join(format!("{raw_id}.md")),
                    content_hash: String::new(),
                };
                let md = doc
                    .to_markdown()
                    .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;
                write_atomic(&doc.path, &md)
                    .map_err(|e| RmcpError::internal_error(e.to_string(), None))?;

                let block = ContentBlock::json(serde_json::json!({
                    "saved": true,
                    "id": raw_id,
                    "path": doc.path.to_string_lossy()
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
        let docs = self.load_docs()?;
        let resources: Vec<Resource> = docs
            .into_iter()
            .map(|doc| {
                let scheme = match doc.frontmatter.kind {
                    AssetKind::Skill => "skill",
                    AssetKind::Rule => "rule",
                    AssetKind::Persona => "persona",
                    AssetKind::Prompt => "prompt",
                };
                let uri = format!("{scheme}://{}", doc.frontmatter.id);
                let mut r = Resource::new(uri, doc.frontmatter.id)
                    .with_title(doc.frontmatter.title)
                    .with_mime_type("text/markdown");
                if let Some(desc) = doc.frontmatter.description {
                    r = r.with_description(desc);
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
        let (_, id) = request.uri.split_once("://").ok_or_else(|| {
            RmcpError::invalid_params(format!("invalid resource URI: {}", request.uri), None)
        })?;
        let docs = self.load_docs()?;
        let doc = docs
            .iter()
            .find(|d| d.frontmatter.id == id)
            .ok_or_else(|| {
                RmcpError::resource_not_found(format!("resource `{}` not found", request.uri), None)
            })?;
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

/// Builds an Axum router serving `rmcp` Streamable HTTP at `/mcp` protected by
/// constant-time Bearer Token verification.
pub fn build_http_router(vault_dir: PathBuf, bearer_token: String) -> Router {
    let expected = Arc::new(format!("Bearer {bearer_token}"));
    let vault_for_factory = vault_dir;
    let mcp_service = StreamableHttpService::new(
        move || Ok(InkantMcpServer::new(vault_for_factory.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    Router::new()
        .nest_service("/mcp", mcp_service)
        .layer(middleware::from_fn_with_state(
            expected,
            require_bearer_auth,
        ))
}

async fn require_bearer_auth(
    State(expected): State<Arc<String>>,
    req: Request,
    next: Next,
) -> Response {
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
    let router = build_http_router(vault_dir, bearer_token);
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
        assert!(McpServerConfig::default().validate().is_ok());

        let token = generate_bearer_token();
        assert_eq!(token.len(), 64);

        let cfg = generate_client_mcp_config(
            McpClientTarget::Cursor,
            "inkant",
            "C:\\Users\\demo\\inkant-vault",
        );
        assert_eq!(cfg["mcpServers"]["inkant"]["command"], "inkant");
    }
}
