//! `inkant` — Local-first Rust CLI sharing the exact same engine as the desktop app.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use inkant_core::load_vault;
use inkant_mcp::{McpServerConfig, list_prompts};
use inkant_os::default_spotlight_hotkey;
use inkant_search::search_hot_path;
use inkant_security::scan_sensitive_data;
use inkant_template::{estimate_tokens_fast, extract_variables, render_template};

#[derive(Parser)]
#[command(
    name = "inkant",
    version,
    about = "Inkant (墨咒) — Instant local-first Prompt, Persona & Agent Skill CLI"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List or search prompts & skills in a local Markdown vault
    List {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(short, long)]
        query: Option<String>,
    },
    /// Render a prompt template with `key=value` variable arguments
    Render {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        /// Prompt ID (e.g. code-review)
        id: String,
        /// Variable pairs formatted as key=value
        #[arg(short = 'v', long = "var")]
        vars: Vec<String>,
    },
    /// Print MCP prompt catalog JSON for inspection
    McpList {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
    },
    /// Check local OS environment, hotkey defaults, and security config
    Doctor,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::List { vault, query } => {
            let docs = load_vault(&vault)
                .with_context(|| format!("failed to load vault at {}", vault.display()))?;
            let q = query.unwrap_or_default();
            let hits = search_hot_path(&docs, &q, 50);
            for hit in hits {
                let alias = hit
                    .alias
                    .as_deref()
                    .map(|a| format!(" [{a}]"))
                    .unwrap_or_default();
                println!(
                    "{:<18}{}  {} (score={})",
                    hit.id, alias, hit.title, hit.score
                );
            }
        }
        Commands::Render { vault, id, vars } => {
            let docs = load_vault(&vault)?;
            let doc = docs
                .iter()
                .find(|d| d.frontmatter.id == id)
                .with_context(|| format!("prompt `{id}` not found in {}", vault.display()))?;

            let mut values = HashMap::new();
            for spec in &doc.frontmatter.variables {
                if let Some(def) = &spec.default {
                    values.insert(spec.name.clone(), def.clone());
                }
            }
            for pair in vars {
                if let Some((k, v)) = pair.split_once('=') {
                    values.insert(k.to_string(), v.to_string());
                }
            }

            let rendered = render_template(&doc.body, &values)?;
            let findings = scan_sensitive_data(&rendered);
            if !findings.is_empty() {
                eprintln!(
                    "[privacy-shield] Detected {} potential sensitive item(s) in rendered output.",
                    findings.len()
                );
            }
            let tokens = estimate_tokens_fast(&rendered);
            let declared = extract_variables(&doc.body)?;
            eprintln!("[inkant] vars={declared:?} est_tokens≈{tokens}");
            println!("{rendered}");
        }
        Commands::McpList { vault } => {
            let docs = load_vault(&vault)?;
            let catalog = list_prompts(&docs);
            println!("{}", serde_json::to_string_pretty(&catalog)?);
        }
        Commands::Doctor => {
            let mcp_cfg = McpServerConfig::default();
            mcp_cfg.validate()?;
            println!("Inkant Doctor");
            println!("  OS:                {}", std::env::consts::OS);
            println!("  Arch:              {}", std::env::consts::ARCH);
            println!("  Default Hotkey:    {}", default_spotlight_hotkey());
            println!(
                "  MCP Loopback Bind: {} (bearer={})",
                mcp_cfg.bind_addr, mcp_cfg.require_bearer_token
            );
        }
    }
    Ok(())
}
