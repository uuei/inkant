//! Lightweight 1-click MCP client configuration generator extracted into
//! `inkant-core` so GUI clients (e.g. `inkant-desktop`) do not need to pull in
//! heavy server-side dependencies (`rmcp`, `axum`, `schemars`).

use std::borrow::Cow;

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

/// Strips Windows verbatim path prefixes (`\\?\` and `\\?\UNC\`) produced by
/// `std::fs::canonicalize` so Node-based MCP clients parse paths cleanly.
pub fn strip_windows_verbatim_prefix(path: &str) -> Cow<'_, str> {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        Cow::Owned(format!(r"\\{rest}"))
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        Cow::Borrowed(rest)
    } else {
        Cow::Borrowed(path)
    }
}

/// Generates ready-to-merge MCP client JSON configuration for `target`.
pub fn generate_client_mcp_config(
    target: McpClientTarget,
    binary_path: &str,
    vault_path: &str,
) -> serde_json::Value {
    let clean_bin = strip_windows_verbatim_prefix(binary_path);
    let clean_vault = strip_windows_verbatim_prefix(vault_path);
    let entry = serde_json::json!({
        "command": clean_bin.as_ref(),
        "args": ["mcp", "--stdio", "--vault", clean_vault.as_ref()]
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
    fn generates_valid_client_mcp_configs_and_strips_windows_verbatim_prefix() {
        let cfg = generate_client_mcp_config(McpClientTarget::Cursor, "inkant", "/tmp/vault");
        assert_eq!(cfg["mcpServers"]["inkant"]["command"], "inkant");
        assert_eq!(
            cfg["mcpServers"]["inkant"]["args"],
            serde_json::json!(["mcp", "--stdio", "--vault", "/tmp/vault"])
        );

        let win_cfg = generate_client_mcp_config(
            McpClientTarget::ClaudeDesktop,
            r"\\?\C:\Program Files\Inkant\inkant.exe",
            r"\\?\C:\Users\dev\inkant-vault",
        );
        assert_eq!(
            win_cfg["mcpServers"]["inkant"]["command"],
            r"C:\Program Files\Inkant\inkant.exe"
        );
        assert_eq!(
            win_cfg["mcpServers"]["inkant"]["args"][3],
            r"C:\Users\dev\inkant-vault"
        );

        let unc_cfg = generate_client_mcp_config(
            McpClientTarget::Antigravity,
            "inkant",
            r"\\?\UNC\nas\prompts\vault",
        );
        assert_eq!(
            unc_cfg["mcpServers"]["inkant"]["args"][3],
            r"\\nas\prompts\vault"
        );
    }
}
