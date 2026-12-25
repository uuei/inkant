//! Template engine for Inkant:
//! - MiniJinja AST variable extraction & merging with frontmatter `VariableSpec`
//! - Recursive `@include(slug)` DAG expansion with cycle & depth protection
//! - Reliable cross-platform context injectors (`{{clipboard}}`, `{{file:...}}`,
//!   `{{url.readable}}`, pinned-project `{{git.diff}}` / `{{git.branch}}`)
//! - Exact BPE token counting via `tiktoken-rs` (`o200k_base`) + instant heuristic fallback.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use inkant_core::{PromptDoc, VariableSpec};
use minijinja::Environment;
use regex::Regex;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tiktoken_rs::CoreBPE;

const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_FILE_INJECT_BYTES: usize = 128 * 1024;
const MAX_GIT_DIFF_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("Template syntax or render error: {0}")]
    Render(#[from] minijinja::Error),
    #[error("Circular @include detected: {0}")]
    CircularInclude(String),
    #[error("Maximum @include nesting depth ({MAX_INCLUDE_DEPTH}) exceeded at: {0}")]
    MaxIncludeDepth(String),
    #[error("Included prompt not found: {0}")]
    MissingInclude(String),
    #[error("Unsupported URL scheme (only http/https allowed): {0}")]
    UnsupportedUrlScheme(String),
    #[error("URL fetch error: {0}")]
    Http(#[from] reqwest::Error),
}

static INCLUDE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@include\(([a-zA-Z0-9_\-/]+)\)").expect("valid @include regex"));

static FILE_INJECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*file:([^}\n]+?)\s*\}\}").expect("valid file inject regex")
});

static O200K_BPE: LazyLock<Option<CoreBPE>> = LazyLock::new(|| tiktoken_rs::o200k_base().ok());

/// Runtime context values supplied when rendering a prompt in Spotlight / Studio / CLI / MCP.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RenderContext {
    pub variables: HashMap<String, String>,
    pub clipboard: Option<String>,
    pub pinned_git_repo: Option<PathBuf>,
    pub readable_url_text: Option<String>,
    pub base_dir: Option<PathBuf>,
}

/// Result of a full template render pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderOutput {
    pub text: String,
    pub exact_tokens: usize,
    pub fast_tokens: usize,
    pub resolved_includes: Vec<String>,
}

/// Extracts all undeclared variable names referenced in a MiniJinja template.
pub fn extract_variables(source: &str) -> Result<Vec<String>, TemplateError> {
    // Strip `{{file:...}}` before MiniJinja parses because `:` is not valid Jinja identifier syntax.
    let sanitized = FILE_INJECT_RE.replace_all(source, "");
    let mut env = Environment::new();
    env.add_template("prompt", &sanitized)?;
    let tmpl = env.get_template("prompt")?;
    let vars: BTreeSet<String> = tmpl.undeclared_variables(true).into_iter().collect();
    Ok(vars.into_iter().collect())
}

/// Merges frontmatter-declared `VariableSpec`s with AST-discovered undeclared variables
/// so even hand-typed `{{topic}}` automatically renders as an interactive chip.
pub fn resolve_variable_specs(doc: &PromptDoc) -> Result<Vec<VariableSpec>, TemplateError> {
    let mut specs = doc.frontmatter.variables.clone();
    let declared: HashSet<String> = specs.iter().map(|v| v.name.clone()).collect();
    let builtins = ["clipboard", "git", "url"];

    for var in extract_variables(&doc.body)? {
        if declared.contains(&var) || builtins.contains(&var.as_str()) {
            continue;
        }
        specs.push(VariableSpec {
            name: var.clone(),
            label: Some(var),
            kind: "text".to_string(),
            options: Vec::new(),
            default: None,
            source: None,
        });
    }
    Ok(specs)
}

/// Expands `@include(slug)` directives recursively with cycle & max-depth protection.
pub fn expand_includes(
    root_id: &str,
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<String, TemplateError> {
    let mut visited = Vec::new();
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    expand_inner(source, resolver, &mut stack, &mut visited, 0)
}

fn expand_inner(
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
    stack: &mut HashSet<String>,
    resolved_list: &mut Vec<String>,
    depth: usize,
) -> Result<String, TemplateError> {
    let mut out = String::with_capacity(source.len());
    let mut last_end = 0;

    for caps in INCLUDE_RE.captures_iter(source) {
        let m = caps.get(0).expect("full match");
        let slug = caps.get(1).expect("slug capture").as_str();
        out.push_str(&source[last_end..m.start()]);

        if depth >= MAX_INCLUDE_DEPTH {
            return Err(TemplateError::MaxIncludeDepth(slug.to_string()));
        }
        if !stack.insert(slug.to_string()) {
            return Err(TemplateError::CircularInclude(slug.to_string()));
        }
        let target_body =
            resolver(slug).ok_or_else(|| TemplateError::MissingInclude(slug.to_string()))?;
        resolved_list.push(slug.to_string());
        let expanded = expand_inner(&target_body, resolver, stack, resolved_list, depth + 1)?;
        stack.remove(slug);

        out.push_str(&expanded);
        last_end = m.end();
    }
    out.push_str(&source[last_end..]);
    Ok(out)
}

/// Expands `{{file:path/to/file}}` tokens into syntax-fenced code blocks safely bounded to 128 KiB.
pub fn inject_file_tokens(source: &str, base_dir: Option<&Path>) -> String {
    FILE_INJECT_RE
        .replace_all(source, |caps: &regex::Captures<'_>| {
            let raw_path = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            let candidate = Path::new(raw_path);
            let full_path = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else if let Some(base) = base_dir {
                base.join(candidate)
            } else {
                candidate.to_path_buf()
            };

            match fs::read(&full_path) {
                Ok(bytes) => {
                    let truncated = bytes.len() > MAX_FILE_INJECT_BYTES;
                    let slice = if truncated {
                        &bytes[..MAX_FILE_INJECT_BYTES]
                    } else {
                        &bytes[..]
                    };
                    let text = String::from_utf8_lossy(slice);
                    let lang = full_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("text");
                    let suffix = if truncated {
                        "\n/* ... truncated at 128 KiB by Inkant ... */"
                    } else {
                        ""
                    };
                    format!(
                        "// file: {}\n```{}\n{}{}\n```",
                        raw_path, lang, text, suffix
                    )
                }
                Err(err) => format!("[inkant: unable to read file `{raw_path}`: {err}]"),
            }
        })
        .into_owned()
}

/// Reads `git diff` (staged + unstaged) and current branch from an explicitly pinned Git repo.
pub fn read_pinned_git_context(repo_dir: &Path) -> (String, String) {
    let branch = Command::new("git")
        .args(["-C"])
        .arg(repo_dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());

    let diff_out = Command::new("git")
        .args(["-C"])
        .arg(repo_dir)
        .args(["diff", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| o.stdout)
        .filter(|b| !b.is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["-C"])
                .arg(repo_dir)
                .args(["diff"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| o.stdout)
        })
        .unwrap_or_default();

    let diff = if diff_out.len() > MAX_GIT_DIFF_BYTES {
        let mut s = String::from_utf8_lossy(&diff_out[..MAX_GIT_DIFF_BYTES]).into_owned();
        s.push_str("\n... [diff truncated at 64 KiB by Inkant]");
        s
    } else {
        String::from_utf8_lossy(&diff_out).into_owned()
    };

    (branch, diff)
}

/// Extracts clean readable article text from raw HTML using `scraper` (local Readability).
pub fn extract_readable_html(html: &str) -> String {
    let doc = Html::parse_document(html);
    let preferred_selectors = ["article", "main", "[role=\"main\"]", "body"];
    let noise_tags = [
        "script", "style", "noscript", "nav", "footer", "header", "aside", "svg",
    ];

    let root = preferred_selectors
        .iter()
        .filter_map(|sel| Selector::parse(sel).ok())
        .find_map(|sel| doc.select(&sel).next());

    let mut lines = Vec::new();
    if let Some(el) = root {
        collect_clean_text(el, &noise_tags, &mut lines);
    } else {
        for text in doc.root_element().text() {
            let t = text.trim();
            if !t.is_empty() {
                lines.push(t.to_string());
            }
        }
    }

    lines.join("\n")
}

fn collect_clean_text(node: scraper::ElementRef<'_>, noise: &[&str], out: &mut Vec<String>) {
    let tag = node.value().name();
    if noise.contains(&tag) {
        return;
    }
    for child in node.children() {
        if let Some(text) = child.value().as_text() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        } else if let Some(el) = scraper::ElementRef::wrap(child) {
            collect_clean_text(el, noise, out);
        }
    }
}

/// Fetches a webpage over HTTP/HTTPS and extracts clean readable text locally.
pub async fn fetch_url_readable(url: &str) -> Result<String, TemplateError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(TemplateError::UnsupportedUrlScheme(url.to_string()));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent("Inkant/0.1 (Local-First Prompt Manager)")
        .build()?;
    let html = client.get(url).send().await?.text().await?;
    Ok(extract_readable_html(&html))
}

/// Simple key-value render helper (kept compatible with CLI & MCP calls).
pub fn render_template(
    source: &str,
    values: &HashMap<String, String>,
) -> Result<String, TemplateError> {
    let mut env = Environment::new();
    env.add_template("prompt", source)?;
    let tmpl = env.get_template("prompt")?;
    Ok(tmpl.render(values)?)
}

/// Full production render pipeline: `@include` expansion -> `{{file:...}}` injection ->
/// MiniJinja render with `variables`, `clipboard`, `git.{branch,diff}`, `url.readable` ->
/// exact + fast token count.
pub fn render_full(
    root_id: &str,
    source: &str,
    ctx: &RenderContext,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<RenderOutput, TemplateError> {
    let mut resolved_includes = Vec::new();
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    let expanded = expand_inner(source, resolver, &mut stack, &mut resolved_includes, 0)?;
    let with_files = inject_file_tokens(&expanded, ctx.base_dir.as_deref());

    let (git_branch, git_diff) = ctx
        .pinned_git_repo
        .as_deref()
        .map(read_pinned_git_context)
        .unwrap_or_else(|| (String::new(), String::new()));

    let mut env = Environment::new();
    env.add_template("prompt", &with_files)?;
    let tmpl = env.get_template("prompt")?;

    let mut map: HashMap<String, minijinja::Value> = ctx
        .variables
        .iter()
        .map(|(k, v)| (k.clone(), minijinja::Value::from(v.clone())))
        .collect();
    map.entry("clipboard".to_string())
        .or_insert_with(|| minijinja::Value::from(ctx.clipboard.clone().unwrap_or_default()));
    map.insert(
        "git".to_string(),
        minijinja::context! { branch => git_branch, diff => git_diff },
    );
    map.insert(
        "url".to_string(),
        minijinja::context! { readable => ctx.readable_url_text.clone().unwrap_or_default() },
    );

    let text = tmpl.render(minijinja::Value::from(map))?;
    let exact_tokens = count_tokens_exact(&text);
    let fast_tokens = estimate_tokens_fast(&text);
    Ok(RenderOutput {
        text,
        exact_tokens,
        fast_tokens,
        resolved_includes,
    })
}

/// Exact BPE token counter backed by cached `tiktoken-rs` (`o200k_base`).
pub fn count_tokens_exact(text: &str) -> usize {
    if let Some(bpe) = O200K_BPE.as_ref() {
        bpe.encode_with_special_tokens(text).len()
    } else {
        estimate_tokens_fast(text)
    }
}

/// Ultra-fast zero-allocation token estimation heuristic for keystroke-level UI updates.
pub fn estimate_tokens_fast(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    (cjk * 2).div_ceil(3) + other.div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_variables_expands_nested_includes_and_detects_cycles() {
        let lookup = |slug: &str| -> Option<String> {
            match slug {
                "rules/no-slop" => Some("禁止空话。".to_string()),
                "persona" => Some("你是首席工程师。@include(rules/no-slop)".to_string()),
                "a" => Some("A @include(b)".to_string()),
                "b" => Some("B @include(a)".to_string()),
                _ => None,
            }
        };

        let expanded = expand_includes("root", "@include(persona)\n请审 {{ code }}", &lookup)
            .expect("nested include ok");
        assert!(expanded.contains("你是首席工程师。禁止空话。"));

        let vars = extract_variables(&expanded).expect("extract ok");
        assert_eq!(vars, vec!["code"]);

        let err = expand_includes("root", "@include(a)", &lookup).unwrap_err();
        assert!(matches!(err, TemplateError::CircularInclude(ref s) if s == "a"));
    }

    #[test]
    fn injects_file_html_readability_and_pinned_git_diff() {
        let dir = tempdir().expect("tempdir");
        let sample_rs = dir.path().join("demo.rs");
        fs::write(&sample_rs, "pub fn add(a: i32, b: i32) -> i32 { a + b }\n").unwrap();

        // Create a real miniature git repository to test pinned {{git.branch}} & {{git.diff}}
        Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "test@inkant.dev"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Inkant Test"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["add", "demo.rs"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        Command::new("git")
            .args(["commit", "-m", "init"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        fs::write(
            &sample_rs,
            "pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }\n",
        )
        .unwrap();

        let html = "<html><head><script>alert(1)</script></head><body><nav>Menu</nav><article><h1>Rust Tip</h1><p>Use WAL mode.</p></article><footer>Copyright</footer></body></html>";
        let clean_article = extract_readable_html(html);
        assert!(clean_article.contains("Rust Tip"));
        assert!(clean_article.contains("Use WAL mode."));
        assert!(!clean_article.contains("alert(1)"));
        assert!(!clean_article.contains("Menu"));

        let ctx = RenderContext {
            variables: HashMap::from([("lang".into(), "Rust".into())]),
            clipboard: Some("clip-data".into()),
            pinned_git_repo: Some(dir.path().to_path_buf()),
            readable_url_text: Some(clean_article),
            base_dir: Some(dir.path().to_path_buf()),
        };

        let src = "Lang={{ lang }}\nClip={{ clipboard }}\nBranch={{ git.branch }}\nDiff:\n{{ git.diff }}\nWeb={{ url.readable }}\n{{file:demo.rs}}";
        let out = render_full("test", src, &ctx, &|_| None).expect("render_full ok");
        assert!(out.text.contains("Branch=main"));
        assert!(out.text.contains("saturating_add"));
        assert!(out.text.contains("```rs"));
        assert!(out.text.contains("Use WAL mode."));
        assert!(out.exact_tokens > 20);
        assert!(out.fast_tokens > 10);
    }
}
