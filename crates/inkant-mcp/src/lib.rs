//! Local MCP Server domain bridge & strict security defaults:
//! - stdio transport for Claude Code / Cursor / Antigravity
//! - optional Streamable HTTP strictly bound to `127.0.0.1` + Bearer Token auth.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use inkant_core::PromptDoc;
use inkant_search::search_hot_path;
use inkant_template::render_template;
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

/// Metadata summary returned by `prompts/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpPromptDescriptor {
    pub name: String,
    pub title: String,
    pub description: Option<String>,
    pub arguments: Vec<String>,
}

/// Lists all vault documents as MCP prompt descriptors.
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

/// Resolves and renders a prompt for `prompts/get`.
pub fn get_rendered_prompt(
    docs: &[PromptDoc],
    name: &str,
    args: &HashMap<String, String>,
) -> Result<String, McpError> {
    let doc = docs
        .iter()
        .find(|d| d.frontmatter.id == name)
        .ok_or_else(|| McpError::PromptNotFound(name.to_string()))?;
    Ok(render_template(&doc.body, args)?)
}

/// Exposes vault search for MCP tool `search_prompts`.
pub fn search_prompts_tool(docs: &[PromptDoc], query: &str, limit: usize) -> serde_json::Value {
    let hits = search_hot_path(docs, query, limit);
    serde_json::json!({ "hits": hits })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_http_bind() {
        let bad = McpServerConfig {
            bind_addr: "0.0.0.0:38421".parse().expect("valid addr"),
            require_bearer_token: true,
        };
        assert!(matches!(
            bad.validate(),
            Err(McpError::InsecureBindAddress(_))
        ));
        assert!(McpServerConfig::default().validate().is_ok());
    }
}
