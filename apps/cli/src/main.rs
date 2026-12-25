//! `inkant` — Local-first Rust CLI sharing the exact same engine as the Tauri v2 desktop app.

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use inkant_core::importers::{
    export_rules_one_way, export_skill_one_way, import_cherry_studio_json, import_csv,
    import_obsidian_folder, import_raycast_json,
};
use inkant_core::presets::seed_starter_vault;
use inkant_core::{AssetFrontmatter, AssetKind, PromptDoc, load_vault, open_shadow_cache};
use inkant_llm::{lint_prompt, polish_prompt_local};
use inkant_mcp::{
    McpClientTarget, McpServerConfig, generate_bearer_token, generate_client_mcp_config,
    list_prompts, serve_http, serve_stdio, validate_bearer_token,
};
use inkant_os::diagnose_os;
use inkant_search::{SearchEngine, search_fts5};
use inkant_security::scan_sensitive_data;
use inkant_template::{RenderContext, render_fast, render_full};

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
        /// Optional explicit Git repository path for {{git.diff}} / {{git.branch}}
        #[arg(long)]
        git_repo: Option<PathBuf>,
        /// Optional clipboard content for {{clipboard}}
        #[arg(long)]
        clipboard: Option<String>,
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
        } => {
            let docs = load_vault(&vault)
                .with_context(|| format!("failed to load vault at {}", vault.display()))?;
            let db_path = vault.join(".inkant").join("cache.db");
            let mut conn = open_shadow_cache(&db_path)?;
            let mut engine = SearchEngine::default();
            engine.sync_index(&mut conn, &docs)?;
            let q = query.unwrap_or_default();
            let hits = engine.search_hybrid(&conn, &q, limit)?;
            for hit in hits {
                let alias = hit
                    .alias
                    .as_deref()
                    .map(|a| format!(" [{a}]"))
                    .unwrap_or_default();
                let ft = if hit.matched_fulltext { " [fts]" } else { "" };
                println!(
                    "{:<18}{}  {} (score={}){}",
                    hit.id, alias, hit.title, hit.score, ft
                );
            }
        }
        Commands::Render {
            vault,
            id,
            vars,
            git_repo,
            clipboard,
        } => {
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

            let ctx = RenderContext {
                variables: values,
                clipboard,
                pinned_git_repo: git_repo,
                readable_url_text: None,
                base_dir: Some(vault.clone()),
            };
            let out = render_full(&doc.frontmatter.id, &doc.body, &ctx, &|slug| {
                docs.iter()
                    .find(|d| d.frontmatter.id == slug)
                    .map(|d| d.body.clone())
            })?;

            let findings = scan_sensitive_data(&out.text);
            if !findings.is_empty() {
                eprintln!(
                    "[privacy-shield] Detected {} potential sensitive item(s) in rendered output.",
                    findings.len()
                );
            }
            eprintln!(
                "[inkant] exact_tokens={} fast_tokens={} includes={:?}",
                out.exact_tokens, out.fast_tokens, out.resolved_includes
            );
            println!("{}", out.text);
        }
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
            let json = generate_client_mcp_config(client.into(), &binary, &abs.to_string_lossy());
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
            let docs = load_vault(&vault)?;
            let doc = docs
                .iter()
                .find(|d| d.frontmatter.id == id)
                .with_context(|| format!("skill `{id}` not found"))?;
            let dest = export_skill_one_way(doc, &to)?;
            println!("Exported skill to {}", dest.display());
        }
        Commands::ExportRules { vault, to, ids } => {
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
    fn builtin_benchmark_reports_fast_and_full_render_and_preserves_json_keys() {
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
}
