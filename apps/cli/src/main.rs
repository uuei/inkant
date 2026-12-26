//! `inkant` — Local-first Rust CLI sharing the exact same engine as the Tauri v2 desktop app.

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use inkant_core::importers::{
    export_rules_one_way, export_skill_one_way, import_cherry_studio_json, import_csv,
    import_obsidian_folder, import_raycast_json,
};
use inkant_core::presets::seed_starter_vault;
use inkant_core::{
    AssetFrontmatter, AssetKind, BackupRestoreReport, ConflictPolicy, MAX_BACKUP_JSON_BYTES,
    PromptDoc, VaultStats, export_vault_backup, load_vault, open_shadow_cache, query_vault_stats,
    restore_vault_backup, scan_vault_raw, strip_windows_verbatim_prefix, write_atomic,
};
use inkant_llm::{lint_prompt, polish_prompt_local};
use inkant_mcp::{
    McpClientTarget, McpServerConfig, generate_bearer_token, generate_client_mcp_config,
    list_prompts, serve_http, serve_stdio, validate_bearer_token,
};
use inkant_os::diagnose_os;
use inkant_search::{SearchEngine, SearchFilter, SearchHit, search_fts5};
use inkant_security::{redact_sensitive_data, scan_sensitive_data};
use inkant_template::{
    RenderContext, inspect_template_health, read_pinned_git_context, render_fast, render_full,
};
use serde::Serialize;

#[derive(Parser)]
#[command(
    name = "inkant",
    version,
    about = "Inkant (墨咒) — Instant local-first Prompt, Persona & Agent Skill CLI & MCP Server"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum ClientKind {
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
    Antigravity,
    CherryStudio,
}

impl From<ClientKind> for McpClientTarget {
    fn from(value: ClientKind) -> Self {
        match value {
            ClientKind::ClaudeDesktop => Self::ClaudeDesktop,
            ClientKind::ClaudeCode => Self::ClaudeCode,
            ClientKind::Cursor => Self::Cursor,
            ClientKind::Antigravity => Self::Antigravity,
            ClientKind::CherryStudio => Self::CherryStudio,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ImportFormat {
    Raycast,
    Cherry,
    Csv,
    Obsidian,
}

#[derive(Clone, Copy, ValueEnum)]
enum AssetKindArg {
    Prompt,
    Persona,
    Skill,
    Rule,
}

impl From<AssetKindArg> for AssetKind {
    fn from(value: AssetKindArg) -> Self {
        match value {
            AssetKindArg::Prompt => Self::Prompt,
            AssetKindArg::Persona => Self::Persona,
            AssetKindArg::Skill => Self::Skill,
            AssetKindArg::Rule => Self::Rule,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ConflictPolicyArg {
    Skip,
    Rename,
    Overwrite,
}

impl From<ConflictPolicyArg> for ConflictPolicy {
    fn from(value: ConflictPolicyArg) -> Self {
        match value {
            ConflictPolicyArg::Skip => Self::Skip,
            ConflictPolicyArg::Rename => Self::Rename,
            ConflictPolicyArg::Overwrite => Self::Overwrite,
        }
    }
}

#[derive(Subcommand)]
enum BackupCommands {
    /// Export the vault (and optional local usage stats) into a single portable JSON file
    Export {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Restore assets from a single-file JSON backup into a vault
    Restore {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(long)]
        from: PathBuf,
        #[arg(long, value_enum, default_value_t = ConflictPolicyArg::Skip)]
        conflict: ConflictPolicyArg,
    },
}

#[derive(Subcommand)]
enum Commands {
    /// Seed a vault folder with the 12 curated bilingual starter cards
    Init {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
    },
    /// List or search prompts & skills (alias, Chinese pinyin initials, fuzzy, and FTS5)
    List {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(short, long)]
        query: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Show only pinned assets
        #[arg(long)]
        pinned: bool,
        /// Filter by tag (case-insensitive)
        #[arg(long)]
        tag: Option<String>,
        /// Filter by asset kind (prompt, persona, skill, rule)
        #[arg(long, value_enum)]
        kind: Option<AssetKindArg>,
        /// Output hits as JSON
        #[arg(long)]
        json: bool,
    },
    /// Render a prompt with `@include`, variables, file/git.diff context, exact token count & privacy scan
    Render {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        /// Prompt ID (e.g. code-review)
        id: String,
        /// Variable pairs formatted as key=value
        #[arg(short = 'v', long = "var")]
        vars: Vec<String>,
        /// Optional explicit Git repository path for {{git.diff}} / {{git.branch}} and `source: git.diff` variables
        #[arg(long)]
        git_repo: Option<PathBuf>,
        /// Optional clipboard content for {{clipboard}} and `source: clipboard` variables
        #[arg(long)]
        clipboard: Option<String>,
        /// Automatically redact detected API keys, tokens, and PII in rendered output
        #[arg(long)]
        redact: bool,
    },
    /// Validate an entire vault for CI/pre-commit (YAML, IDs, aliases, Jinja syntax, `@include` graph, privacy)
    Validate {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        /// Treat warnings (e.g. undeclared/unused variables) as exit code 1 failures
        #[arg(long)]
        strict: bool,
        /// Output structured JSON validation report
        #[arg(long)]
        json: bool,
        /// Scan asset bodies for hardcoded API keys, private keys, database URLs, and PII
        #[arg(long)]
        check_privacy: bool,
    },
    /// Display local zero-telemetry usage statistics, top cards, tag counts, and 14-day activity
    Stats {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(long, default_value_t = 10)]
        top: usize,
        /// Output statistics as JSON
        #[arg(long)]
        json: bool,
    },
    /// Export or restore a single-file offline JSON vault backup
    Backup {
        #[command(subcommand)]
        action: BackupCommands,
    },
    /// Run the official local `rmcp` MCP Server over stdio or loopback HTTP
    Mcp {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        /// Use stdio transport (default for Claude Code / Cursor / Antigravity)
        #[arg(long, default_value_t = true)]
        stdio: bool,
        /// Serve Streamable HTTP strictly on loopback (e.g. 127.0.0.1:38421)
        #[arg(long)]
        http: Option<SocketAddr>,
    },
    /// Print MCP prompt catalog JSON
    McpList {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
    },
    /// Print 1-click MCP JSON configuration for Claude / Cursor / Antigravity / Cherry Studio
    McpConfig {
        client: ClientKind,
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(long, default_value = "inkant")]
        binary: String,
    },
    /// Lint & structurally polish a rough prompt offline with red/green diff summary
    Polish {
        /// Rough prompt text
        text: String,
    },
    /// Import prompts from Raycast JSON, Cherry Studio JSON, CSV, or Obsidian folder
    Import {
        format: ImportFormat,
        source: PathBuf,
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
    },
    /// One-way export an Agent Skill (`SKILL.md`) or IDE Rules file
    ExportSkill {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        id: String,
        #[arg(long)]
        to: PathBuf,
    },
    /// One-way export composed rule assets into `.cursorrules`, `CLAUDE.md`, or `AGENTS.md`
    ExportRules {
        #[arg(long, default_value = "./vault-samples")]
        vault: PathBuf,
        #[arg(long)]
        to: PathBuf,
        ids: Vec<String>,
    },
    /// Run reproducible search, indexing, and template throughput benchmarks (prints JSON)
    Bench {
        #[arg(long, default_value_t = 2000)]
        docs: usize,
        #[arg(long)]
        json: bool,
    },
    /// Check local OS environment, hotkey defaults, and MCP security config
    Doctor,
}

#[derive(Debug, Clone, Serialize)]
struct ValidationIssue {
    severity: String,
    code: String,
    path: String,
    asset_id: Option<String>,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
struct ValidateReport {
    vault: String,
    total_files: usize,
    valid_docs: usize,
    error_count: usize,
    warning_count: usize,
    passed: bool,
    issues: Vec<ValidationIssue>,
}

struct RenderedCliOutput {
    text: String,
    exact_tokens: usize,
    fast_tokens: usize,
    resolved_includes: Vec<String>,
    sensitive_count: usize,
    redacted: bool,
}

fn ensure_existing_vault_dir(vault: &Path) -> Result<()> {
    if !vault.exists() {
        anyhow::bail!(
            "vault directory does not exist: {} (run `inkant init --vault {}` first)",
            vault.display(),
            vault.display()
        );
    }
    if !vault.is_dir() {
        anyhow::bail!("vault path is not a directory: {}", vault.display());
    }
    Ok(())
}

fn list_vault_assets(
    vault: &Path,
    query: Option<&str>,
    limit: usize,
    filter: &SearchFilter,
) -> Result<Vec<SearchHit>> {
    ensure_existing_vault_dir(vault)?;
    let docs = load_vault(vault)
        .with_context(|| format!("failed to load vault at {}", vault.display()))?;
    let db_path = vault.join(".inkant").join("cache.db");
    let mut conn = open_shadow_cache(&db_path)?;
    let mut engine = SearchEngine::default();
    engine.sync_index(&mut conn, &docs)?;
    let q = query.unwrap_or_default();
    let hits = engine.search_hybrid_filtered(&conn, q, limit, filter)?;
    Ok(hits)
}

/// Renders a prompt from `vault`, filling declared variable defaults and automatic `spec.source`
/// bindings (`clipboard`, `git.diff`, `git.branch`) before applying explicit `-v key=value`
/// overrides (#41 High#9), with optional `--redact` privacy sanitization.
fn render_prompt_from_vault(
    vault: &Path,
    id: &str,
    vars: &[String],
    git_repo: Option<&Path>,
    clipboard: Option<&str>,
    redact: bool,
) -> Result<RenderedCliOutput> {
    ensure_existing_vault_dir(vault)?;
    let docs = load_vault(vault)?;
    let doc = docs
        .iter()
        .find(|d| d.frontmatter.id == id)
        .with_context(|| format!("prompt `{id}` not found in {}", vault.display()))?;

    let mut values = HashMap::new();
    let mut cached_git: Option<(String, String)> = None;

    for spec in &doc.frontmatter.variables {
        if let Some(def) = &spec.default {
            values.insert(spec.name.clone(), def.clone());
        }
        match spec.source.as_deref() {
            Some("clipboard") => {
                if let Some(clip) = clipboard {
                    values.insert(spec.name.clone(), clip.to_string());
                }
            }
            Some("git.diff") => {
                if let Some(repo) = git_repo {
                    let (_, diff) = cached_git.get_or_insert_with(|| read_pinned_git_context(repo));
                    values.insert(spec.name.clone(), diff.clone());
                }
            }
            Some("git.branch") => {
                if let Some(repo) = git_repo {
                    let (branch, _) =
                        cached_git.get_or_insert_with(|| read_pinned_git_context(repo));
                    values.insert(spec.name.clone(), branch.clone());
                }
            }
            _ => {}
        }
    }

    for pair in vars {
        if let Some((k, v)) = pair.split_once('=') {
            values.insert(k.to_string(), v.to_string());
        }
    }

    let ctx = RenderContext {
        variables: values,
        clipboard: clipboard.map(str::to_string),
        pinned_git_repo: git_repo.map(Path::to_path_buf),
        readable_url_text: None,
        base_dir: Some(vault.to_path_buf()),
    };
    let out = render_full(&doc.frontmatter.id, &doc.body, &ctx, &|slug| {
        docs.iter()
            .find(|d| d.frontmatter.id == slug)
            .map(|d| d.body.clone())
    })?;

    let findings = scan_sensitive_data(&out.text);
    let final_text = if redact {
        redact_sensitive_data(&out.text)
    } else {
        out.text
    };

    Ok(RenderedCliOutput {
        text: final_text,
        exact_tokens: out.exact_tokens,
        fast_tokens: out.fast_tokens,
        resolved_includes: out.resolved_includes,
        sensitive_count: findings.len(),
        redacted: redact && !findings.is_empty(),
    })
}

/// Performs CI-grade validation over an Inkant vault (`#39 P0-4`):
/// - File/YAML/UTF-8/ID/alias checks via `scan_vault_raw`
/// - Template syntax, dangling/cyclic `@include`, undeclared/unused variables via `inspect_template_health`
/// - Optional privacy scan via `scan_sensitive_data`.
fn validate_vault(vault: &Path, strict: bool, check_privacy: bool) -> Result<ValidateReport> {
    ensure_existing_vault_dir(vault)?;
    let scan = scan_vault_raw(vault)?;
    let docs_by_id: HashMap<&str, &PromptDoc> = scan
        .docs
        .iter()
        .map(|d| (d.frontmatter.id.as_str(), d))
        .collect();

    let mut issues: Vec<ValidationIssue> = Vec::new();
    for ferr in &scan.file_errors {
        let rel = ferr
            .path
            .strip_prefix(vault)
            .unwrap_or(&ferr.path)
            .to_string_lossy()
            .into_owned();
        issues.push(ValidationIssue {
            severity: "error".to_string(),
            code: ferr.code.clone(),
            path: rel,
            asset_id: None,
            message: ferr.message.clone(),
        });
    }

    for doc in &scan.docs {
        let rel = doc
            .path
            .strip_prefix(vault)
            .unwrap_or(&doc.path)
            .to_string_lossy()
            .into_owned();
        let tmpl = inspect_template_health(
            &doc.frontmatter.id,
            &doc.body,
            &doc.frontmatter.variables,
            &|slug| docs_by_id.get(slug).map(|d| d.body.clone()),
        );
        if let Some(err_msg) = tmpl.syntax_error {
            issues.push(ValidationIssue {
                severity: "error".to_string(),
                code: "TEMPLATE_SYNTAX_ERROR".to_string(),
                path: rel.clone(),
                asset_id: Some(doc.frontmatter.id.clone()),
                message: format!("MiniJinja syntax error: {err_msg}"),
            });
        }
        for slug in tmpl.dangling_includes {
            issues.push(ValidationIssue {
                severity: "error".to_string(),
                code: "DANGLING_INCLUDE".to_string(),
                path: rel.clone(),
                asset_id: Some(doc.frontmatter.id.clone()),
                message: format!("Dangling @include target `{slug}` not found in vault"),
            });
        }
        for slug in tmpl.cyclic_includes {
            issues.push(ValidationIssue {
                severity: "error".to_string(),
                code: "CYCLIC_INCLUDE".to_string(),
                path: rel.clone(),
                asset_id: Some(doc.frontmatter.id.clone()),
                message: format!("Circular @include dependency detected at `{slug}`"),
            });
        }
        for var in tmpl.undeclared_vars {
            issues.push(ValidationIssue {
                severity: "warning".to_string(),
                code: "UNDECLARED_VARIABLE".to_string(),
                path: rel.clone(),
                asset_id: Some(doc.frontmatter.id.clone()),
                message: format!("Body uses undeclared variable `{{{{ {var} }}}}`"),
            });
        }
        for var in tmpl.unused_vars {
            issues.push(ValidationIssue {
                severity: "warning".to_string(),
                code: "UNUSED_VARIABLE".to_string(),
                path: rel.clone(),
                asset_id: Some(doc.frontmatter.id.clone()),
                message: format!("Frontmatter declares unused variable `{var}`"),
            });
        }
        if check_privacy {
            for finding in scan_sensitive_data(&doc.body) {
                issues.push(ValidationIssue {
                    severity: "error".to_string(),
                    code: "SENSITIVE_DATA_DETECTED".to_string(),
                    path: rel.clone(),
                    asset_id: Some(doc.frontmatter.id.clone()),
                    message: format!(
                        "Detected sensitive {:?} fragment (`{}`) in prompt body",
                        finding.kind, finding.preview
                    ),
                });
            }
        }
    }

    let error_count = issues.iter().filter(|i| i.severity == "error").count();
    let warning_count = issues.iter().filter(|i| i.severity == "warning").count();
    let passed = error_count == 0 && (!strict || warning_count == 0);

    Ok(ValidateReport {
        vault: vault.to_string_lossy().into_owned(),
        total_files: scan.total_markdown_files,
        valid_docs: scan.docs.len(),
        error_count,
        warning_count,
        passed,
        issues,
    })
}

fn collect_vault_stats(vault: &Path, top: usize) -> Result<VaultStats> {
    ensure_existing_vault_dir(vault)?;
    let docs = load_vault(vault)?;
    let db_path = vault.join(".inkant").join("cache.db");
    let conn = if db_path.exists() {
        open_shadow_cache(&db_path)?
    } else {
        // Keep `inkant stats` strictly read-only when `.inkant/cache.db` does not yet exist.
        open_shadow_cache(Path::new(":memory:"))?
    };
    let stats = query_vault_stats(&conn, &docs, top)?;
    Ok(stats)
}

fn export_backup_to_file(vault: &Path, out_path: &Path) -> Result<usize> {
    ensure_existing_vault_dir(vault)?;
    let db_path = vault.join(".inkant").join("cache.db");
    let conn = if db_path.exists() {
        Some(open_shadow_cache(&db_path)?)
    } else {
        None
    };
    let backup = export_vault_backup(vault, conn.as_ref())?;
    let count = backup.assets.len();
    let json = serde_json::to_string_pretty(&backup)?;
    write_atomic(out_path, &json)?;
    Ok(count)
}

fn restore_backup_from_file(
    vault: &Path,
    from_path: &Path,
    conflict: ConflictPolicy,
) -> Result<BackupRestoreReport> {
    let meta = fs::metadata(from_path)
        .with_context(|| format!("failed to read backup file {}", from_path.display()))?;
    if meta.len() > MAX_BACKUP_JSON_BYTES as u64 {
        anyhow::bail!(
            "backup file `{}` exceeds {} byte limit",
            from_path.display(),
            MAX_BACKUP_JSON_BYTES
        );
    }
    let raw = fs::read_to_string(from_path)
        .with_context(|| format!("failed to read backup file {}", from_path.display()))?;

    let vault_existed = vault.exists();
    let db_path = vault.join(".inkant").join("cache.db");
    let mut conn = open_shadow_cache(&db_path)?;
    match restore_vault_backup(&raw, vault, Some(&conn), conflict) {
        Ok(report) => {
            let docs = load_vault(vault)?;
            let mut engine = SearchEngine::default();
            engine.sync_index(&mut conn, &docs)?;
            Ok(report)
        }
        Err(err) => {
            drop(conn);
            if !vault_existed {
                let _ = fs::remove_dir_all(vault);
            }
            Err(err.into())
        }
    }
}

fn print_vault_stats_table(stats: &VaultStats) {
    println!("Inkant Vault Stats (100% Local-First · Zero Telemetry)");
    println!("======================================================");
    println!(
        "  Assets:         {} total (Prompt: {}, Persona: {}, Skill: {}, Rule: {})",
        stats.total_assets,
        stats.prompt_count,
        stats.persona_count,
        stats.skill_count,
        stats.rule_count
    );
    println!("  Pinned:         {}", stats.pinned_count);
    println!("  Total Uses:     {}", stats.total_uses);
    println!("  Chars Saved:    {}", stats.total_chars_saved);
    println!(
        "  Time Saved:     ~{:.1} min",
        stats.estimated_minutes_saved
    );

    if !stats.top_assets.is_empty() {
        println!("\nTop Assets:");
        println!(
            "  {:<20} {:<8} {:>6} {:>10}  Title",
            "ID", "Alias", "Uses", "Chars"
        );
        println!("  {}", "-".repeat(66));
        for item in &stats.top_assets {
            let alias = item.alias.as_deref().unwrap_or("-");
            let pin = if item.pinned { "★ " } else { "" };
            println!(
                "  {:<20} {:<8} {:>6} {:>10}  {}{}",
                item.id, alias, item.use_count, item.chars_saved, pin, item.title
            );
        }
    }

    if !stats.top_tags.is_empty() {
        let tags_line: Vec<String> = stats
            .top_tags
            .iter()
            .map(|t| format!("#{} ({})", t.tag, t.count))
            .collect();
        println!("\nTop Tags: {}", tags_line.join("  "));
    }

    let max_uses = stats
        .daily_series_14d
        .iter()
        .map(|d| d.uses)
        .max()
        .unwrap_or(0);
    println!("\n14-Day Activity (UTC):");
    for point in &stats.daily_series_14d {
        let bar_len = if max_uses == 0 {
            0
        } else {
            ((point.uses as f64 / max_uses as f64) * 20.0).ceil() as usize
        };
        let bar = "█".repeat(bar_len);
        println!("  {}  {:>4}  {}", point.day, point.uses, bar);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Init { vault } => {
            let written = seed_starter_vault(&vault)?;
            println!("Seeded {written} starter cards in {}", vault.display());
        }
        Commands::List {
            vault,
            query,
            limit,
            pinned,
            tag,
            kind,
            json,
        } => {
            let filter = SearchFilter {
                kind: kind.map(Into::into),
                tag,
                pinned_only: pinned,
                frequent_only: false,
            };
            let hits = list_vault_assets(&vault, query.as_deref(), limit, &filter)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for hit in hits {
                    let alias = hit
                        .alias
                        .as_deref()
                        .map(|a| format!(" [{a}]"))
                        .unwrap_or_default();
                    let pin = if hit.pinned { "★ " } else { "" };
                    let ft = if hit.matched_fulltext { " [fts]" } else { "" };
                    println!(
                        "{:<18}{}  {}{} (score={}){}",
                        hit.id, alias, pin, hit.title, hit.score, ft
                    );
                }
            }
        }
        Commands::Render {
            vault,
            id,
            vars,
            git_repo,
            clipboard,
            redact,
        } => {
            let rendered = render_prompt_from_vault(
                &vault,
                &id,
                &vars,
                git_repo.as_deref(),
                clipboard.as_deref(),
                redact,
            )?;
            if rendered.redacted {
                eprintln!(
                    "[privacy-shield] Redacted {} sensitive item(s) in rendered output.",
                    rendered.sensitive_count
                );
            } else if rendered.sensitive_count > 0 {
                eprintln!(
                    "[privacy-shield] Detected {} potential sensitive item(s) in rendered output (pass --redact to mask).",
                    rendered.sensitive_count
                );
            }
            eprintln!(
                "[inkant] exact_tokens={} fast_tokens={} includes={:?}",
                rendered.exact_tokens, rendered.fast_tokens, rendered.resolved_includes
            );
            println!("{}", rendered.text);
        }
        Commands::Validate {
            vault,
            strict,
            json,
            check_privacy,
        } => {
            let report = validate_vault(&vault, strict, check_privacy)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Inkant Validate: {} file(s), {} valid doc(s), {} error(s), {} warning(s)",
                    report.total_files, report.valid_docs, report.error_count, report.warning_count
                );
                for issue in &report.issues {
                    let id_part = issue
                        .asset_id
                        .as_deref()
                        .map(|id| format!(" ({id})"))
                        .unwrap_or_default();
                    println!(
                        "  [{}] {} {}{}: {}",
                        issue.severity.to_uppercase(),
                        issue.code,
                        issue.path,
                        id_part,
                        issue.message
                    );
                }
            }
            if !report.passed {
                std::process::exit(1);
            }
        }
        Commands::Stats { vault, top, json } => {
            let stats = collect_vault_stats(&vault, top)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&stats)?);
            } else {
                print_vault_stats_table(&stats);
            }
        }
        Commands::Backup { action } => match action {
            BackupCommands::Export { vault, out } => {
                let count = export_backup_to_file(&vault, &out)?;
                println!(
                    "Exported {count} asset(s) from {} to {}",
                    vault.display(),
                    out.display()
                );
            }
            BackupCommands::Restore {
                vault,
                from,
                conflict,
            } => {
                let report = restore_backup_from_file(&vault, &from, conflict.into())?;
                println!(
                    "Restored backup into {} (total={}, imported={}, created={}, renamed={}, overwritten={}, skipped={}, snapshotted={})",
                    vault.display(),
                    report.total,
                    report.imported,
                    report.created,
                    report.renamed,
                    report.overwritten,
                    report.skipped,
                    report.snapshotted
                );
            }
        },
        Commands::Mcp { vault, stdio, http } => {
            if let Some(bind_addr) = http {
                let cfg = McpServerConfig {
                    bind_addr,
                    require_bearer_token: true,
                };
                cfg.validate()?;
                let (token, from_env) =
                    resolve_mcp_http_token(std::env::var("INKANT_MCP_TOKEN").ok())?;
                eprintln!("[inkant-mcp] Loopback HTTP: http://{bind_addr}/mcp");
                eprintln!(
                    "[inkant-mcp] Security:      Host/Origin loopback-only, 1 MiB body limit, constant-time Bearer auth"
                );
                if from_env {
                    eprintln!(
                        "[inkant-mcp] Bearer Auth:   using INKANT_MCP_TOKEN from environment ({} bytes; value hidden)",
                        token.len()
                    );
                } else {
                    eprintln!(
                        "[inkant-mcp] Bearer Token:  {token} (ephemeral 256-bit; set INKANT_MCP_TOKEN to avoid printing secrets)"
                    );
                }
                serve_http(vault, cfg, token).await?;
            } else if stdio {
                serve_stdio(vault).await?;
            }
        }
        Commands::McpList { vault } => {
            ensure_existing_vault_dir(&vault)?;
            let docs = load_vault(&vault)?;
            let catalog = list_prompts(&docs);
            println!("{}", serde_json::to_string_pretty(&catalog)?);
        }
        Commands::McpConfig {
            client,
            vault,
            binary,
        } => {
            let abs = fs::canonicalize(&vault).unwrap_or(vault);
            let abs_str = abs.to_string_lossy();
            let clean_path = strip_windows_verbatim_prefix(&abs_str);
            let json = generate_client_mcp_config(client.into(), &binary, clean_path.as_ref());
            println!("{}", serde_json::to_string_pretty(&json)?);
        }
        Commands::Polish { text } => {
            let diags = lint_prompt(&text);
            let suggestion = polish_prompt_local(&text);
            println!("Diagnostics: {}", diags.len());
            for d in &diags {
                println!("  [{}] {}: {}", d.severity, d.code, d.message);
            }
            println!("\n--- Polished ---\n{}", suggestion.polished);
        }
        Commands::Import {
            format,
            source,
            vault,
        } => {
            let imported = match format {
                ImportFormat::Raycast => {
                    let raw = fs::read_to_string(&source)?;
                    import_raycast_json(&raw, &vault)?
                }
                ImportFormat::Cherry => {
                    let raw = fs::read_to_string(&source)?;
                    import_cherry_studio_json(&raw, &vault)?
                }
                ImportFormat::Csv => {
                    let raw = fs::read_to_string(&source)?;
                    import_csv(&raw, &vault)?
                }
                ImportFormat::Obsidian => import_obsidian_folder(&source, &vault)?,
            };
            println!(
                "Imported {} asset(s) into {}",
                imported.len(),
                vault.display()
            );
        }
        Commands::ExportSkill { vault, id, to } => {
            ensure_existing_vault_dir(&vault)?;
            let docs = load_vault(&vault)?;
            let doc = docs
                .iter()
                .find(|d| d.frontmatter.id == id)
                .with_context(|| format!("skill `{id}` not found"))?;
            let dest = export_skill_one_way(doc, &to)?;
            println!("Exported skill to {}", dest.display());
        }
        Commands::ExportRules { vault, to, ids } => {
            ensure_existing_vault_dir(&vault)?;
            let docs = load_vault(&vault)?;
            let selected: Vec<&PromptDoc> = ids
                .iter()
                .filter_map(|id| docs.iter().find(|d| &d.frontmatter.id == id))
                .collect();
            if selected.is_empty() {
                anyhow::bail!("no matching rule assets found for ids: {ids:?}");
            }
            let dest = export_rules_one_way(&selected, &to)?;
            println!("Exported {} rule(s) to {}", selected.len(), dest.display());
        }
        Commands::Bench { docs: count, json } => {
            let report = run_builtin_benchmark(count)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Inkant Benchmark ({count} bilingual docs)");
                println!("  Total Chars:        {}", report["total_chars"]);
                println!("  Cold Index (ms):    {}", report["cold_index_ms"]);
                println!(
                    "  Hot Pinyin P50/P95/P99 (ms): {} / {} / {}",
                    report["hot_p50_ms"], report["hot_p95_ms"], report["hot_p99_ms"]
                );
                println!(
                    "  FTS5 Body  P50/P95/P99 (ms): {} / {} / {}",
                    report["fts5_p50_ms"], report["fts5_p95_ms"], report["fts5_p99_ms"]
                );
                println!(
                    "  Template Fast   (ops/s):     {}",
                    report["template_render_fast_ops_per_sec"]
                );
                println!(
                    "  Template Render (ops/s):     {}",
                    report["template_renders_per_sec"]
                );
                println!(
                    "  Tiktoken Exact  (ops/s):     {}",
                    report["tiktoken_ops_per_sec"]
                );
            }
        }
        Commands::Doctor => {
            let diag = diagnose_os();
            let mcp_cfg = McpServerConfig::default();
            mcp_cfg.validate()?;
            println!("Inkant Doctor");
            println!("  OS:                {} ({})", diag.os, diag.session_type);
            println!("  Arch:              {}", std::env::consts::ARCH);
            println!("  Default Hotkey:    {}", diag.default_hotkey);
            println!("  Auto-Paste Ready:  {}", diag.supports_auto_paste);
            println!(
                "  MCP Loopback Bind: {} (bearer={})",
                mcp_cfg.bind_addr, mcp_cfg.require_bearer_token
            );
            for note in diag.notes {
                println!("  Note:              {note}");
            }
        }
    }
    Ok(())
}

fn run_builtin_benchmark(count: usize) -> Result<serde_json::Value> {
    if count == 0 {
        anyhow::bail!("--docs must be at least 1 (got 0)");
    }

    let titles = [
        "深度代码审查与并发安全审计",
        "地道职场沟通润色与邮件改写",
        "架构权衡分析与微服务拆分方案",
        "SQL 慢查询诊断与复合索引优化",
        "多模型提示词对比与结构化精炼",
        "周报高密度成果提炼与汇报模板",
        "长文网页速读与反直觉观点抽取",
        "报错堆栈根因定位与排障清单",
    ];
    let paragraph = "在现代 Rust 与人工智能智能体（AI Agent）工程实践中，本地优先（Local-First）的数据主权、毫秒级响应与零锁定 Markdown 资产至关重要。本模板用于系统性排查并发锁竞争、SQLite WAL 写冲突、异步取消安全、上下文窗口膨胀以及跨平台 Windows/macOS/Linux 剪贴板事务恢复等核心工程挑战，并输出可直接落地的最小重构代码与量化基准验证脚本。";
    let long_body = format!(
        "{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}"
    );

    let docs: Vec<PromptDoc> = (0..count)
        .map(|i| {
            let title = format!("🚀{} #{i:04}", titles[i % titles.len()]);
            let body = format!(
                "{long_body}\n\n唯一标识词条：token_marker_{i:04}，专属关键词：墨咒引擎优化_{i:04}。"
            );
            PromptDoc {
                frontmatter: AssetFrontmatter {
                    id: format!("prompt-{i:04}"),
                    title,
                    alias: if i < 20 { Some(format!("p{i}")) } else { None },
                    kind: if i % 10 == 0 {
                        AssetKind::Skill
                    } else {
                        AssetKind::Prompt
                    },
                    tags: vec!["Rust".into(), "性能".into(), format!("tag{}", i % 12)],
                    description: None,
                    variables: vec![],
                    pinned: false,
                },
                content_hash: format!("h{i}"),
                body,
                path: PathBuf::from(format!("prompt-{i:04}.md")),
            }
        })
        .collect();

    let total_chars: usize = docs
        .iter()
        .map(|d| d.frontmatter.title.chars().count() + d.body.chars().count())
        .sum();

    let tmp_dir = std::env::temp_dir().join(format!("inkant-bench-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    let mut conn = open_shadow_cache(&tmp_dir.join("bench.db"))?;
    let mut engine = SearchEngine::default();

    let t0 = Instant::now();
    engine.rebuild_index(&mut conn, &docs)?;
    let cold_index_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let hot_queries = [
        "dmsc", "zcr", "jgqh", "sql", "zb", "p5", "bcdc", "lwyd", "mc", "cr",
    ];
    let mut hot_ms = Vec::with_capacity(100);
    for _ in 0..10 {
        for q in &hot_queries {
            let t = Instant::now();
            let _ = engine.search_hot_path(q, 20);
            hot_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    let fts_queries = [
        "并发锁竞争",
        "剪贴板事务",
        "token_marker_0100",
        "墨咒引擎优化_0050",
        "SQLite WAL",
        "重构代码",
        "上下文窗口",
        "数据主权",
    ];
    let mut fts_ms = Vec::with_capacity(80);
    for _ in 0..10 {
        for q in &fts_queries {
            let t = Instant::now();
            let _ = search_fts5(&conn, q, 20)?;
            fts_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    // Template render throughput with nested @include
    let tmpl_src = "@include(base)\n请审查 {{ lang }} 代码：\n{{ code }}";
    let resolver = |slug: &str| -> Option<String> {
        match slug {
            "base" => Some("你是首席架构师。@include(rule)".into()),
            "rule" => Some("禁止空泛废话，给出具体行号与修复代码。".into()),
            _ => None,
        }
    };
    let mut vars = HashMap::new();
    vars.insert("lang".into(), "Rust".into());
    vars.insert("code".into(), "fn main() { println!(\"Inkant\"); }".into());
    let ctx = RenderContext {
        variables: vars,
        ..Default::default()
    };
    // Template render throughput with nested @include:
    // 1. Hot-path `render_fast` (zero tiktoken overhead)
    let fast_iters = 5_000usize;
    let t_fast = Instant::now();
    for _ in 0..fast_iters {
        let _ = render_fast("bench", tmpl_src, &ctx, &resolver)?;
    }
    let fast_sec = t_fast.elapsed().as_secs_f64().max(1e-6);
    let template_render_fast_ops_per_sec = (fast_iters as f64) / fast_sec;

    // 2. Warm up BPE table once so `render_full` and `count_tokens_exact` measure steady-state throughput
    let sample_text = &docs[0].body;
    let _ = inkant_template::count_tokens_exact(sample_text);

    let render_iters = 500usize;
    let t_render = Instant::now();
    for _ in 0..render_iters {
        let _ = render_full("bench", tmpl_src, &ctx, &resolver)?;
    }
    let render_sec = t_render.elapsed().as_secs_f64().max(1e-6);
    let template_renders_per_sec = (render_iters as f64) / render_sec;

    // 3. Exact tiktoken throughput on 1,000-char bilingual text
    let tok_iters = 200usize;
    let t_tok = Instant::now();
    for _ in 0..tok_iters {
        let _ = inkant_template::count_tokens_exact(sample_text);
    }
    let tok_sec = t_tok.elapsed().as_secs_f64().max(1e-6);
    let tiktoken_ops_per_sec = (tok_iters as f64) / tok_sec;

    let _ = fs::remove_dir_all(&tmp_dir);

    let pct = |samples: &mut Vec<f64>, p: f64| -> f64 {
        samples.sort_by(|a, b| a.total_cmp(b));
        let idx = (((samples.len() as f64) * p).ceil() as usize)
            .saturating_sub(1)
            .min(samples.len().saturating_sub(1));
        (samples[idx] * 1000.0).round() / 1000.0
    };

    Ok(serde_json::json!({
        "docs": count,
        "total_chars": total_chars,
        "cold_index_ms": (cold_index_ms * 100.0).round() / 100.0,
        "hot_p50_ms": pct(&mut hot_ms, 0.50),
        "hot_p95_ms": pct(&mut hot_ms, 0.95),
        "hot_p99_ms": pct(&mut hot_ms, 0.99),
        "fts5_p50_ms": pct(&mut fts_ms, 0.50),
        "fts5_p95_ms": pct(&mut fts_ms, 0.95),
        "fts5_p99_ms": pct(&mut fts_ms, 0.99),
        "template_render_fast_ops_per_sec": template_render_fast_ops_per_sec.round(),
        "template_renders_per_sec": template_renders_per_sec.round(),
        "tiktoken_ops_per_sec": tiktoken_ops_per_sec.round(),
    }))
}

fn resolve_mcp_http_token(env_val: Option<String>) -> Result<(String, bool)> {
    match env_val {
        Some(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim().to_string();
            validate_bearer_token(&trimmed).with_context(
                || "INKANT_MCP_TOKEN must be at least 32 printable non-whitespace ASCII bytes",
            )?;
            Ok((trimmed, true))
        }
        _ => Ok((generate_bearer_token(), false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkant_core::record_asset_usage_with_chars;
    use std::process::{Command, Stdio};
    use tempfile::tempdir;

    #[test]
    fn resolves_mcp_http_token_from_env_or_generates_strong_random() {
        let (generated, from_env) = resolve_mcp_http_token(None).expect("generated ok");
        assert!(!from_env);
        assert!(generated.len() >= 32);

        assert!(resolve_mcp_http_token(Some("too-short".into())).is_err());

        let custom = "a".repeat(40);
        let (tok, from_env) =
            resolve_mcp_http_token(Some(format!("  {custom}  "))).expect("env ok");
        assert!(from_env);
        assert_eq!(tok, custom);
    }

    #[test]
    fn builtin_benchmark_rejects_zero_docs_and_preserves_json_keys() {
        // #41 Med#8: `--docs 0` must return a clear error instead of panicking on `&docs[0]`.
        assert!(run_builtin_benchmark(0).is_err());

        let report = run_builtin_benchmark(8).expect("small bench ok");
        for key in [
            "docs",
            "total_chars",
            "cold_index_ms",
            "hot_p50_ms",
            "hot_p95_ms",
            "hot_p99_ms",
            "fts5_p50_ms",
            "fts5_p95_ms",
            "fts5_p99_ms",
            "template_render_fast_ops_per_sec",
            "template_renders_per_sec",
            "tiktoken_ops_per_sec",
        ] {
            assert!(
                report.get(key).is_some(),
                "missing expected bench JSON key: {key}"
            );
        }
        assert!(
            report["template_render_fast_ops_per_sec"]
                .as_f64()
                .unwrap_or(0.0)
                > 0.0,
            "template_render_fast_ops_per_sec must be > 0"
        );
    }

    #[test]
    fn list_rejects_nonexistent_vault_without_creating_dir_and_supports_filters() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        assert!(
            list_vault_assets(&missing, None, 20, &SearchFilter::default()).is_err(),
            "missing vault must return error"
        );
        assert!(
            !missing.exists(),
            "list must NEVER create an empty dir or .inkant/cache.db for nonexistent vault (#41 Med#8)"
        );

        let vault = dir.path().join("vault");
        seed_starter_vault(&vault).expect("seed");
        // Mark `code-review` pinned
        let cr_path = vault.join("code-review.md");
        let cr_raw = fs::read_to_string(&cr_path).unwrap();
        let mut cr_doc = PromptDoc::parse_markdown(&cr_path, &cr_raw).unwrap();
        cr_doc.frontmatter.pinned = true;
        write_atomic(&cr_path, &cr_doc.to_markdown().unwrap()).unwrap();

        let pinned_hits = list_vault_assets(
            &vault,
            None,
            20,
            &SearchFilter {
                pinned_only: true,
                ..Default::default()
            },
        )
        .expect("pinned list");
        assert_eq!(pinned_hits.len(), 1);
        assert_eq!(pinned_hits[0].id, "code-review");

        let rule_hits = list_vault_assets(
            &vault,
            None,
            20,
            &SearchFilter {
                kind: Some(AssetKind::Rule),
                ..Default::default()
            },
        )
        .expect("rule list");
        assert!(!rule_hits.is_empty());
        assert!(rule_hits.iter().all(|h| h.kind == AssetKind::Rule));
    }

    #[test]
    fn render_fills_clipboard_and_git_diff_sources_and_supports_redact() {
        let dir = tempdir().expect("tempdir");
        let vault = dir.path().join("vault");
        seed_starter_vault(&vault).expect("seed");

        // 1. `--clipboard` populates `source: clipboard` (`code` variable in `code-review`, #41 High#9)
        let clip_out = render_prompt_from_vault(
            &vault,
            "code-review",
            &[],
            None,
            Some("fn hello() { let secret = \"sk-proj-1234567890abcdefghijkl\"; }"),
            false,
        )
        .expect("render with clipboard");
        assert!(clip_out.text.contains("fn hello()"));
        assert!(clip_out.sensitive_count >= 1);
        assert!(!clip_out.redacted);

        // 2. `--redact` masks sensitive API keys in rendered output
        let redacted_out = render_prompt_from_vault(
            &vault,
            "code-review",
            &[],
            None,
            Some("fn hello() { let secret = \"sk-proj-1234567890abcdefghijkl\"; }"),
            true,
        )
        .expect("render with redact");
        assert!(redacted_out.redacted);
        assert!(!redacted_out.text.contains("sk-proj-1234567890abcdefghijkl"));
        assert!(redacted_out.text.contains("[REDACTED:ApiKey]"));

        // 3. Explicit `-v code=...` overrides `--clipboard`
        let override_out = render_prompt_from_vault(
            &vault,
            "code-review",
            &["code=EXPLICIT_VAR_OVERRIDE".to_string()],
            None,
            Some("IGNORED_CLIPBOARD"),
            false,
        )
        .expect("render with var override");
        assert!(override_out.text.contains("EXPLICIT_VAR_OVERRIDE"));
        assert!(!override_out.text.contains("IGNORED_CLIPBOARD"));

        // 4. `--git-repo` populates `source: git.diff` (`diff` variable in `git-commit`, #41 High#9)
        let repo = dir.path().join("repo");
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
                .args(["config", "user.email", "cli@inkant.dev"])
                .status();
            let _ = Command::new("git")
                .args(["-C"])
                .arg(&repo)
                .args(["config", "user.name", "Inkant CLI"])
                .status();
            fs::write(repo.join("main.rs"), "fn a() {}\n").unwrap();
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
            fs::write(repo.join("main.rs"), "fn a() { println!(\"changed\"); }\n").unwrap();

            let git_out =
                render_prompt_from_vault(&vault, "git-commit", &[], Some(&repo), None, false)
                    .expect("render git-commit");
            assert!(
                git_out.text.contains("println!(\"changed\")"),
                "git-commit diff variable must be populated from --git-repo: {}",
                git_out.text
            );
        }
    }

    #[test]
    fn validate_detects_syntax_dangling_include_undeclared_vars_and_privacy() {
        let dir = tempdir().expect("tempdir");
        let vault = dir.path().join("vault");
        seed_starter_vault(&vault).expect("seed");

        // Starter vault passes clean validation
        let clean = validate_vault(&vault, false, true).expect("validate starter");
        assert!(
            clean.passed,
            "starter vault should pass: {:?}",
            clean.issues
        );
        assert_eq!(clean.error_count, 0);

        // Add card with undeclared variable (warning -> passes non-strict, fails --strict)
        write_atomic(
            &vault.join("warn-card.md"),
            "---\nid: warn-card\ntitle: Warn Card\nkind: prompt\n---\n\nHello {{ undeclared_name }}\n",
        )
        .unwrap();
        let non_strict = validate_vault(&vault, false, false).expect("non-strict ok");
        assert!(non_strict.passed);
        assert!(non_strict.warning_count >= 1);
        let strict = validate_vault(&vault, true, false).expect("strict fails on warning");
        assert!(!strict.passed);

        // Add card with dangling `@include` + hardcoded secret (error -> fails with --check-privacy)
        write_atomic(
            &vault.join("bad-card.md"),
            "---\nid: bad-card\ntitle: Bad Card\nkind: prompt\n---\n\n@include(ghost-rule)\nKey: sk-proj-1234567890abcdefghijklmnop\n",
        )
        .unwrap();
        let bad = validate_vault(&vault, false, true).expect("validate bad");
        assert!(!bad.passed);
        assert!(bad.issues.iter().any(|i| i.code == "DANGLING_INCLUDE"));
        assert!(
            bad.issues
                .iter()
                .any(|i| i.code == "SENSITIVE_DATA_DETECTED")
        );
    }

    #[test]
    fn stats_and_backup_export_restore_roundtrip() {
        let dir = tempdir().expect("tempdir");
        let src_vault = dir.path().join("src-vault");
        seed_starter_vault(&src_vault).expect("seed src");

        // `stats` on vault without cache.db stays read-only (does not create .inkant/cache.db)
        let initial_stats = collect_vault_stats(&src_vault, 5).expect("stats ok");
        assert_eq!(initial_stats.total_assets, 12);
        assert!(!src_vault.join(".inkant").join("cache.db").exists());

        // Populate SQLite usage stats and verify `stats` + `backup export` + `backup restore`
        {
            let mut conn = open_shadow_cache(&src_vault.join(".inkant").join("cache.db")).unwrap();
            let docs = load_vault(&src_vault).unwrap();
            let mut engine = SearchEngine::default();
            engine.sync_index(&mut conn, &docs).unwrap();
            record_asset_usage_with_chars(&conn, "code-review", 600).unwrap();
        }
        let stats = collect_vault_stats(&src_vault, 5).expect("stats with usage");
        assert_eq!(stats.total_uses, 1);
        assert_eq!(stats.total_chars_saved, 600);
        assert_eq!(stats.top_assets[0].id, "code-review");

        let backup_file = dir.path().join("vault-backup.json");
        let exported = export_backup_to_file(&src_vault, &backup_file).expect("export backup");
        assert_eq!(exported, 12);

        let dst_vault = dir.path().join("dst-vault");
        let r1 = restore_backup_from_file(&dst_vault, &backup_file, ConflictPolicy::Skip)
            .expect("restore into new vault");
        assert_eq!(r1.imported, 12);
        assert_eq!(r1.created, 12);

        let dst_stats = collect_vault_stats(&dst_vault, 5).expect("dst stats");
        assert_eq!(dst_stats.total_assets, 12);
        assert_eq!(dst_stats.total_uses, 1);
        assert_eq!(dst_stats.total_chars_saved, 600);

        let r2 = restore_backup_from_file(&dst_vault, &backup_file, ConflictPolicy::Rename)
            .expect("restore rename");
        assert_eq!(r2.renamed, 12);
        assert_eq!(load_vault(&dst_vault).unwrap().len(), 24);
    }
}
