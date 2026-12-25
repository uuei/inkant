//! Lightweight 1-click MCP client configuration generator extracted into
//! `inkant-core` so GUI clients (e.g. `inkant-desktop`) do not need to pull in
//! heavy server-side dependencies (`rmcp`, `axum`, `schemars`).

use serde::{Deserialize, Serialize};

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_client_mcp_configs() {
        let cfg = generate_client_mcp_config(McpClientTarget::Cursor, "inkant", "/tmp/vault");
        assert_eq!(cfg["mcpServers"]["inkant"]["command"], "inkant");
        assert_eq!(
            cfg["mcpServers"]["inkant"]["args"],
            serde_json::json!(["mcp", "--stdio", "--vault", "/tmp/vault"])
        );
    }
}
