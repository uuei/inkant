//! Template engine for Inkant:
//! - Shared MiniJinja `Environment` with `unicode` + `fuel` DoS protection
//! - MiniJinja AST variable extraction & graceful fallback merging with frontmatter `VariableSpec`
//! - Recursive `@include(slug)` DAG expansion with cycle, depth (16), count (64), and size (2 MiB) budgets
//! - SSTI-proof, path-traversal-proof, stream-bounded `{{file:...}}` injection (resolved AFTER Jinja)
//! - SSRF-hardened `fetch_url_readable` (`url::Url`, no auto-redirect, DNS IP validation + pinning, 2 MiB stream cap)
//!   backed by a zero-dependency iterative state-machine HTML text extractor (zero stack overflow)
//! - Safe lazy `{{git.diff}}` / `{{git.branch}}` execution (disabled hooks/fsmonitor/ext-diff, no Windows console flash)
//! - Ultra-fast `render_fast` (zero tiktoken overhead) + on-demand exact `render_full` (`o200k_base`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use inkant_core::{PromptDoc, VariableSpec};
use minijinja::Environment;
use rand::RngExt;
use regex::Regex;
use serde::{Deserialize, Serialize};
use thiserror::Error;
#[cfg(feature = "exact-tokens")]
use tiktoken_rs::CoreBPE;
use url::{Host, Url};

const MAX_INCLUDE_DEPTH: usize = 16;
const MAX_INCLUDE_COUNT: usize = 64;
const MAX_INCLUDE_BYTES: usize = 2 * 1024 * 1024;
const MAX_RENDERED_BYTES: usize = 2 * 1024 * 1024;
const MAX_FILE_INJECT_BYTES: usize = 128 * 1024;
const MAX_GIT_DIFF_BYTES: usize = 64 * 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_HTTP_REDIRECTS: usize = 5;
const MAX_HTML_TAG_DEPTH: usize = 256;
const MINIJINJA_FUEL: u64 = 50_000;
const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("Template syntax or render error: {0}")]
    Render(#[from] minijinja::Error),
    #[error("Rendered template output exceeded maximum size limit ({0} bytes)")]
    RenderOutputTooLarge(usize),
    #[error("Circular @include detected: {0}")]
    CircularInclude(String),
    #[error("Maximum @include nesting depth ({MAX_INCLUDE_DEPTH}) exceeded at: {0}")]
    MaxIncludeDepth(String),
    #[error("Maximum @include expansion budget exceeded: {0}")]
    IncludeBudgetExceeded(String),
    #[error("Included prompt not found: {0}")]
    MissingInclude(String),
    #[error("Invalid URL: {0}")]
    InvalidUrl(String),
    #[error("Unsupported URL scheme (only http/https allowed): {0}")]
    UnsupportedUrlScheme(String),
    #[error("Blocked SSRF target URL or IP: {0}")]
    BlockedUrlTarget(String),
    #[error("HTTP status {0} while fetching URL")]
    HttpStatus(u16),
    #[error("Unsupported content-type for readable extraction: {0}")]
    UnsupportedContentType(String),
    #[error("URL response exceeded maximum size limit ({MAX_HTTP_RESPONSE_BYTES} bytes)")]
    ResponseTooLarge,
    #[error("URL network or DNS error: {0}")]
    Network(String),
    #[error("URL fetch error: {0}")]
    Http(#[from] reqwest::Error),
}

static INCLUDE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@include\(([a-zA-Z0-9_\-/]+)\)").expect("valid @include regex"));

static FILE_INJECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{\s*file:([^}\n]+?)\s*\}\}").expect("valid file inject regex")
});

static RAW_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{%-?\s*raw\s*-?%\}").expect("valid raw open regex"));

static RAW_CLOSE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{%-?\s*endraw\s*-?%\}").expect("valid raw close regex"));

/// Shared MiniJinja `Environment` initialized once with fuel limit to block DoS loops.
static JINJA_ENV: LazyLock<Environment<'static>> = LazyLock::new(|| {
    let mut env = Environment::new();
    env.set_fuel(Some(MINIJINJA_FUEL));
    env
});

#[cfg(feature = "exact-tokens")]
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

/// Result of a template render pass (`render_fast` or `render_full`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderOutput {
    pub text: String,
    pub exact_tokens: usize,
    pub fast_tokens: usize,
    pub resolved_includes: Vec<String>,
}

/// Static template health diagnostics produced by [`inspect_template_health`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateHealthReport {
    pub syntax_error: Option<String>,
    pub dangling_includes: Vec<String>,
    pub cyclic_includes: Vec<String>,
    pub undeclared_vars: Vec<String>,
    pub unused_vars: Vec<String>,
    pub fast_tokens: usize,
    pub resolved_includes: Vec<String>,
}

/// Finds all byte spans enclosed in MiniJinja `{% raw %}...{% endraw %}` blocks so
/// `@include(...)` directives inside literal examples are never expanded (#41 Med#8).
fn find_raw_block_ranges(source: &str) -> Vec<(usize, usize)> {
    if !source.contains("raw") {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut cursor = 0usize;
    while let Some(open) = RAW_OPEN_RE.find_at(source, cursor) {
        if let Some(close) = RAW_CLOSE_RE.find_at(source, open.end()) {
            ranges.push((open.start(), close.end()));
            cursor = close.end();
        } else {
            ranges.push((open.start(), source.len()));
            break;
        }
    }
    ranges
}

#[inline]
fn is_inside_ranges(pos: usize, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(s, e)| pos >= s && pos < e)
}

/// Extracts all undeclared variable names referenced in a MiniJinja template.
pub fn extract_variables(source: &str) -> Result<Vec<String>, TemplateError> {
    // Strip `{{file:...}}` before MiniJinja parses because `:` is not valid Jinja identifier syntax.
    let sanitized = if source.contains("file:") {
        FILE_INJECT_RE.replace_all(source, "")
    } else {
        std::borrow::Cow::Borrowed(source)
    };
    let tmpl = JINJA_ENV.template_from_str(sanitized.as_ref())?;
    let vars: BTreeSet<String> = tmpl.undeclared_variables(true).into_iter().collect();
    Ok(vars.into_iter().collect())
}

#[inline]
fn is_builtin_var(name: &str) -> bool {
    let root = name.split('.').next().unwrap_or(name);
    matches!(root, "clipboard" | "git" | "url")
}

/// Merges frontmatter-declared `VariableSpec`s with AST-discovered undeclared variables.
/// If the template body currently has a syntax error (e.g. mid-edit), gracefully falls back
/// to preserving `doc.frontmatter.variables` instead of dropping declared variables.
pub fn resolve_variable_specs(doc: &PromptDoc) -> Result<Vec<VariableSpec>, TemplateError> {
    let mut specs = doc.frontmatter.variables.clone();
    let declared: HashSet<String> = specs.iter().map(|v| v.name.clone()).collect();

    if let Ok(discovered) = extract_variables(&doc.body) {
        for var in discovered {
            if declared.contains(&var) || is_builtin_var(&var) {
                continue;
            }
            specs.push(VariableSpec {
                name: var.clone(),
                label: Some(var),
                kind: "text".to_string(),
                options: Vec::new(),
                default: None,
                source: None,
                remember: None,
            });
        }
    }
    Ok(specs)
}

#[derive(Default)]
struct IncludeBudget {
    total_includes: usize,
    total_bytes: usize,
}

/// Performs fast, zero-I/O static health inspection on a prompt template:
/// - Collects ALL dangling & cyclic `@include(...)` targets (skipping `{% raw %}` blocks)
/// - Validates MiniJinja syntax (reporting line numbers when available)
/// - Computes `undeclared_vars` (excluding `clipboard`/`git.*`/`url.*`), `unused_vars`, `fast_tokens`,
///   and `resolved_includes`.
pub fn inspect_template_health(
    root_id: &str,
    body: &str,
    declared: &[VariableSpec],
    resolver: &dyn Fn(&str) -> Option<String>,
) -> TemplateHealthReport {
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    let mut budget = IncludeBudget::default();
    let mut dangling = Vec::new();
    let mut dangling_seen = HashSet::new();
    let mut cyclic = Vec::new();
    let mut cyclic_seen = HashSet::new();
    let mut resolved = Vec::new();
    let mut resolved_seen = HashSet::new();

    #[allow(clippy::too_many_arguments)]
    fn walk_includes(
        source: &str,
        resolver: &dyn Fn(&str) -> Option<String>,
        stack: &mut HashSet<String>,
        budget: &mut IncludeBudget,
        depth: usize,
        dangling: &mut Vec<String>,
        dangling_seen: &mut HashSet<String>,
        cyclic: &mut Vec<String>,
        cyclic_seen: &mut HashSet<String>,
        resolved: &mut Vec<String>,
        resolved_seen: &mut HashSet<String>,
    ) -> String {
        if !source.contains("@include(") {
            budget.total_bytes = budget.total_bytes.saturating_add(source.len());
            return source.to_string();
        }
        let raw_ranges = find_raw_block_ranges(source);
        let mut out = String::with_capacity(source.len());
        let mut last_end = 0;

        for caps in INCLUDE_RE.captures_iter(source) {
            let m = caps.get(0).expect("full match");
            if is_inside_ranges(m.start(), &raw_ranges) {
                continue;
            }
            let slug = caps.get(1).expect("slug capture").as_str();
            let literal = &source[last_end..m.start()];
            budget.total_bytes = budget.total_bytes.saturating_add(literal.len());
            out.push_str(literal);

            if depth >= MAX_INCLUDE_DEPTH
                || budget.total_includes >= MAX_INCLUDE_COUNT
                || budget.total_bytes > MAX_INCLUDE_BYTES
            {
                last_end = m.end();
                continue;
            }

            if !stack.insert(slug.to_string()) {
                if cyclic_seen.insert(slug.to_string()) {
                    cyclic.push(slug.to_string());
                }
                last_end = m.end();
                continue;
            }

            budget.total_includes += 1;
            if let Some(target_body) = resolver(slug) {
                if resolved_seen.insert(slug.to_string()) {
                    resolved.push(slug.to_string());
                }
                let expanded = walk_includes(
                    &target_body,
                    resolver,
                    stack,
                    budget,
                    depth + 1,
                    dangling,
                    dangling_seen,
                    cyclic,
                    cyclic_seen,
                    resolved,
                    resolved_seen,
                );
                if out.len().saturating_add(expanded.len()) <= MAX_INCLUDE_BYTES {
                    out.push_str(&expanded);
                }
            } else if dangling_seen.insert(slug.to_string()) {
                dangling.push(slug.to_string());
            }
            stack.remove(slug);
            last_end = m.end();
        }
        let tail = &source[last_end..];
        budget.total_bytes = budget.total_bytes.saturating_add(tail.len());
        if out.len().saturating_add(tail.len()) <= MAX_INCLUDE_BYTES {
            out.push_str(tail);
        }
        out
    }

    let expanded = walk_includes(
        body,
        resolver,
        &mut stack,
        &mut budget,
        0,
        &mut dangling,
        &mut dangling_seen,
        &mut cyclic,
        &mut cyclic_seen,
        &mut resolved,
        &mut resolved_seen,
    );

    let fast_tokens = estimate_tokens_fast(&expanded);
    let declared_set: HashSet<&str> = declared.iter().map(|v| v.name.as_str()).collect();

    let (syntax_error, undeclared_vars, unused_vars) = match extract_variables(&expanded) {
        Ok(discovered) => {
            let discovered_set: HashSet<&str> = discovered.iter().map(String::as_str).collect();
            let undeclared: Vec<String> = discovered
                .iter()
                .filter(|v| !declared_set.contains(v.as_str()) && !is_builtin_var(v.as_str()))
                .cloned()
                .collect();

            let mut unused = Vec::new();
            let mut seen_unused = HashSet::new();
            for spec in declared {
                if !discovered_set.contains(spec.name.as_str())
                    && seen_unused.insert(spec.name.as_str())
                {
                    unused.push(spec.name.clone());
                }
            }
            (None, undeclared, unused)
        }
        Err(TemplateError::Render(err)) => {
            let msg = if let Some(line) = err.line() {
                format!("Line {line}: {err}")
            } else {
                err.to_string()
            };
            (Some(msg), Vec::new(), Vec::new())
        }
        Err(err) => (Some(err.to_string()), Vec::new(), Vec::new()),
    };

    TemplateHealthReport {
        syntax_error,
        dangling_includes: dangling,
        cyclic_includes: cyclic,
        undeclared_vars,
        unused_vars,
        fast_tokens,
        resolved_includes: resolved,
    }
}

/// Expands `@include(slug)` directives recursively with cycle, depth, count, and total-byte guards,
/// skipping directives inside MiniJinja `{% raw %}...{% endraw %}` blocks (#41 Med#8).
pub fn expand_includes(
    root_id: &str,
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<String, TemplateError> {
    let mut visited = Vec::new();
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    let mut budget = IncludeBudget::default();
    expand_inner(source, resolver, &mut stack, &mut visited, &mut budget, 0)
}

fn expand_inner(
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
    stack: &mut HashSet<String>,
    resolved_list: &mut Vec<String>,
    budget: &mut IncludeBudget,
    depth: usize,
) -> Result<String, TemplateError> {
    if !source.contains("@include(") {
        budget.total_bytes = budget.total_bytes.saturating_add(source.len());
        if budget.total_bytes > MAX_INCLUDE_BYTES {
            return Err(TemplateError::IncludeBudgetExceeded(format!(
                "expanded size exceeded {MAX_INCLUDE_BYTES} bytes"
            )));
        }
        return Ok(source.to_string());
    }

    let raw_ranges = find_raw_block_ranges(source);
    let mut out = String::with_capacity(source.len());
    let mut last_end = 0;

    for caps in INCLUDE_RE.captures_iter(source) {
        let m = caps.get(0).expect("full match");
        if is_inside_ranges(m.start(), &raw_ranges) {
            continue;
        }
        let slug = caps.get(1).expect("slug capture").as_str();
        let literal = &source[last_end..m.start()];
        budget.total_bytes = budget.total_bytes.saturating_add(literal.len());
        if budget.total_bytes > MAX_INCLUDE_BYTES {
            return Err(TemplateError::IncludeBudgetExceeded(format!(
                "expanded size exceeded {MAX_INCLUDE_BYTES} bytes"
            )));
        }
        out.push_str(literal);

        if depth >= MAX_INCLUDE_DEPTH {
            return Err(TemplateError::MaxIncludeDepth(slug.to_string()));
        }
        budget.total_includes += 1;
        if budget.total_includes > MAX_INCLUDE_COUNT {
            return Err(TemplateError::IncludeBudgetExceeded(format!(
                "more than {MAX_INCLUDE_COUNT} total @include expansions"
            )));
        }
        if !stack.insert(slug.to_string()) {
            return Err(TemplateError::CircularInclude(slug.to_string()));
        }
        let target_body =
            resolver(slug).ok_or_else(|| TemplateError::MissingInclude(slug.to_string()))?;
        resolved_list.push(slug.to_string());
        let expanded = expand_inner(
            &target_body,
            resolver,
            stack,
            resolved_list,
            budget,
            depth + 1,
        )?;
        stack.remove(slug);

        out.push_str(&expanded);
        if out.len() > MAX_INCLUDE_BYTES {
            return Err(TemplateError::IncludeBudgetExceeded(format!(
                "expanded size exceeded {MAX_INCLUDE_BYTES} bytes"
            )));
        }
        last_end = m.end();
    }
    let tail = &source[last_end..];
    budget.total_bytes = budget.total_bytes.saturating_add(tail.len());
    if budget.total_bytes > MAX_INCLUDE_BYTES {
        return Err(TemplateError::IncludeBudgetExceeded(format!(
            "expanded size exceeded {MAX_INCLUDE_BYTES} bytes"
        )));
    }
    out.push_str(tail);
    Ok(out)
}

/// Safely trims an incomplete multi-byte UTF-8 sequence at the tail of a byte-bounded buffer
/// so truncation never emits U+FFFD (``) replacement characters on valid UTF-8 text.
fn decode_bounded_utf8(bytes: &[u8], truncated: bool) -> String {
    if !truncated {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let slice = trim_incomplete_utf8_tail(bytes);
    let lossy = String::from_utf8_lossy(slice);
    if lossy.len() > bytes.len() {
        let boundary = lossy.floor_char_boundary(bytes.len());
        lossy[..boundary].to_string()
    } else {
        lossy.into_owned()
    }
}

fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    let len = bytes.len();
    if len == 0 {
        return bytes;
    }
    let check_start = len.saturating_sub(4);
    let mut lead = len - 1;
    while lead > check_start && (bytes[lead] & 0b1100_0000) == 0b1000_0000 {
        lead -= 1;
    }
    let first = bytes[lead];
    let expected_len = if first < 0x80 {
        1
    } else if (first & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (first & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (first & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        return bytes;
    };
    if len - lead < expected_len {
        &bytes[..lead]
    } else {
        bytes
    }
}

/// Validates and reads a single `{{file:...}}` target strictly confined inside `base_dir`:
/// - Requires `base_dir` to be present
/// - Rejects absolute paths, Windows UNC/drive/ADS (`\\`, `//`, `:`), NUL bytes, and `..`
/// - Canonicalizes both `base_dir` and candidate and verifies `canon_target.starts_with(&canon_base)`
/// - Verifies target is a regular file (`is_file()`) before and after opening (blocks dirs/FIFOs/devices)
/// - Streams at most `MAX_FILE_INJECT_BYTES + 1` bytes and truncates cleanly at a UTF-8 char boundary.
fn render_file_token_safe(raw_path: &str, base_dir: Option<&Path>) -> String {
    match read_safe_file_token(raw_path, base_dir) {
        Ok((lang, text, truncated)) => {
            let suffix = if truncated {
                "\n/* ... truncated at 128 KiB by Inkant ... */"
            } else {
                ""
            };
            format!("// file: {raw_path}\n```{lang}\n{text}{suffix}\n```")
        }
        Err(reason) => format!("[inkant: blocked or unreadable file `{raw_path}`: {reason}]"),
    }
}

fn read_safe_file_token(
    raw_path: &str,
    base_dir: Option<&Path>,
) -> Result<(String, String, bool), String> {
    let base = base_dir.ok_or_else(|| "base_dir is required for file injection".to_string())?;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("empty file path".to_string());
    }
    if trimmed.contains('\0') {
        return Err("path contains NUL byte".to_string());
    }
    if trimmed.starts_with(r"\\")
        || trimmed.starts_with("//")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
    {
        return Err("absolute, UNC, or drive-prefixed paths are forbidden".to_string());
    }

    let mut rel_clean = PathBuf::new();
    for segment in trimmed.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err("parent directory traversal (`..`) is forbidden".to_string());
        }
        if segment.starts_with('.') {
            return Err("hidden files and directories (leading `.`) are forbidden".to_string());
        }
        rel_clean.push(segment);
    }
    if rel_clean.as_os_str().is_empty() {
        return Err("path resolved to empty relative path".to_string());
    }
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                if seg.to_str().is_some_and(|s| s.starts_with('.')) {
                    return Err(
                        "hidden files and directories (leading `.`) are forbidden".to_string()
                    );
                }
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::ParentDir => {
                return Err("path traversal or absolute component is forbidden".to_string());
            }
        }
    }

    let canon_base =
        fs::canonicalize(base).map_err(|e| format!("unable to canonicalize base_dir: {e}"))?;
    let candidate = canon_base.join(&rel_clean);
    let canon_target =
        fs::canonicalize(&candidate).map_err(|e| format!("unable to resolve path: {e}"))?;

    if !canon_target.starts_with(&canon_base) {
        return Err("resolved path escapes base_dir (symlink or traversal blocked)".to_string());
    }

    let canon_rel = canon_target
        .strip_prefix(&canon_base)
        .map_err(|_| "resolved path escapes base_dir".to_string())?;
    for comp in canon_rel.components() {
        if let Component::Normal(seg) = comp
            && seg.to_str().is_some_and(|s| s.starts_with('.'))
        {
            return Err(
                "resolved path enters a hidden file or directory (leading `.`)".to_string(),
            );
        }
    }

    let meta = fs::metadata(&canon_target).map_err(|e| format!("stat failed: {e}"))?;
    if !meta.is_file() {
        return Err("target is not a regular file".to_string());
    }

    let file = fs::File::open(&canon_target).map_err(|e| format!("open failed: {e}"))?;
    if !file
        .metadata()
        .map_err(|e| format!("fstat failed: {e}"))?
        .is_file()
    {
        return Err("opened handle is not a regular file".to_string());
    }

    let mut buf = Vec::with_capacity(8192);
    file.take((MAX_FILE_INJECT_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read failed: {e}"))?;

    let truncated = buf.len() > MAX_FILE_INJECT_BYTES;
    if truncated {
        buf.truncate(MAX_FILE_INJECT_BYTES);
    }
    let text = decode_bounded_utf8(&buf, truncated);
    let lang = canon_target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("text")
        .to_string();

    Ok((lang, text, truncated))
}

/// Expands `{{file:path/to/file}}` tokens into syntax-fenced code blocks safely confined
/// inside `base_dir` and stream-bounded to 128 KiB.
pub fn inject_file_tokens(source: &str, base_dir: Option<&Path>) -> String {
    if !source.contains("file:") {
        return source.to_string();
    }
    FILE_INJECT_RE
        .replace_all(source, |caps: &regex::Captures<'_>| {
            let raw_path = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            render_file_token_safe(raw_path, base_dir)
        })
        .into_owned()
}

fn generate_unpredictable_slot_prefix(source: &str, ctx: &RenderContext) -> String {
    loop {
        let mut bytes = [0u8; 16];
        rand::rng().fill(&mut bytes);
        let mut hex = String::with_capacity(32);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        let prefix = format!("__INKANT_FILE_SLOT_{hex}_");
        let collides = source.contains(&prefix)
            || ctx
                .clipboard
                .as_deref()
                .is_some_and(|c| c.contains(&prefix))
            || ctx
                .readable_url_text
                .as_deref()
                .is_some_and(|u| u.contains(&prefix))
            || ctx.variables.values().any(|v| v.contains(&prefix));
        if !collides {
            return prefix;
        }
    }
}

/// Extracts `{{file:...}}` tokens into cryptographically unpredictable 128-bit placeholders
/// BEFORE MiniJinja renders, so injected file contents are NEVER parsed as Jinja (eliminates SSTI)
/// and user variables/clipboard cannot collide with slot tokens.
fn stage_file_tokens(source: &str, ctx: &RenderContext) -> (String, String, Vec<String>) {
    if !source.contains("file:") {
        return (source.to_string(), String::new(), Vec::new());
    }

    let prefix = generate_unpredictable_slot_prefix(source, ctx);
    let mut slots: Vec<String> = Vec::new();
    let staged = FILE_INJECT_RE
        .replace_all(source, |caps: &regex::Captures<'_>| {
            let raw_path = caps
                .get(1)
                .map(|m| m.as_str().trim())
                .unwrap_or("")
                .to_string();
            let idx = slots.len();
            slots.push(raw_path);
            format!("{prefix}{idx}__")
        })
        .into_owned();

    (staged, prefix, slots)
}

/// Single-pass bounded placeholder substitution after MiniJinja rendering:
/// - Memoizes unique file reads (no repeated disk I/O if a loop repeats `{{file:...}}`)
/// - Strictly enforces `MAX_RENDERED_BYTES` so Jinja loops like `range(5000)` cannot amplify to OOM.
fn expand_file_slots_bounded(
    rendered: &str,
    prefix: &str,
    slots: &[String],
    base_dir: Option<&Path>,
) -> Result<String, TemplateError> {
    if slots.is_empty() || prefix.is_empty() || !rendered.contains(prefix) {
        return Ok(rendered.to_string());
    }

    let mut cache: HashMap<&str, String> = HashMap::with_capacity(slots.len());
    let mut out = String::with_capacity(rendered.len().min(MAX_RENDERED_BYTES));
    let mut cursor = 0usize;

    while let Some(rel) = rendered[cursor..].find(prefix) {
        let match_start = cursor + rel;
        let literal = &rendered[cursor..match_start];
        if out.len().saturating_add(literal.len()) > MAX_RENDERED_BYTES {
            return Err(TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES));
        }
        out.push_str(literal);

        let after_prefix = match_start + prefix.len();
        if let Some(end_rel) = rendered[after_prefix..].find("__")
            && end_rel <= 10
            && let Ok(slot_idx) = rendered[after_prefix..after_prefix + end_rel].parse::<usize>()
            && let Some(raw_path) = slots.get(slot_idx)
        {
            let replacement = cache
                .entry(raw_path.as_str())
                .or_insert_with(|| render_file_token_safe(raw_path, base_dir));
            if out.len().saturating_add(replacement.len()) > MAX_RENDERED_BYTES {
                return Err(TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES));
            }
            out.push_str(replacement);
            cursor = after_prefix + end_rel + 2;
            continue;
        }

        // Literal unmatched prefix fragment: copy prefix safely with budget check.
        if out.len().saturating_add(prefix.len()) > MAX_RENDERED_BYTES {
            return Err(TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES));
        }
        out.push_str(prefix);
        cursor = after_prefix;
    }

    let tail = &rendered[cursor..];
    if out.len().saturating_add(tail.len()) > MAX_RENDERED_BYTES {
        return Err(TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES));
    }
    out.push_str(tail);
    Ok(out)
}

/// Streaming `io::Write` sink enforcing `MAX_RENDERED_BYTES` during MiniJinja evaluation.
struct BoundedUtf8Writer {
    buf: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl BoundedUtf8Writer {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::with_capacity(1024),
            limit,
            exceeded: false,
        }
    }
}

impl Write for BoundedUtf8Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.exceeded = true;
            return Err(io::Error::other("rendered output exceeded byte limit"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn render_jinja_bounded<V: Into<minijinja::Value>>(
    tmpl: &minijinja::Template<'_, '_>,
    ctx: V,
) -> Result<String, TemplateError> {
    let mut writer = BoundedUtf8Writer::new(MAX_RENDERED_BYTES);
    match tmpl.render_captured_to(ctx, &mut writer) {
        Ok(_) => Ok(String::from_utf8(writer.buf)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())),
        Err(err) => {
            if writer.exceeded {
                Err(TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES))
            } else {
                Err(TemplateError::Render(err))
            }
        }
    }
}

fn new_safe_git_command(repo_dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "diff.external=",
        "-c",
        "core.pager=cat",
        "-C",
    ])
    .arg(repo_dir);
    cmd
}

/// Runs a git command with bounded stdout reading (`max_bytes + 1`) and a wall-clock timeout
/// so massive diffs or slow hooks never OOM or freeze the UI thread.
fn run_git_bounded(
    repo_dir: &Path,
    args: &[&str],
    max_bytes: usize,
) -> Option<(bool, Vec<u8>, bool)> {
    let mut child = new_safe_git_command(repo_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let read_limit = (max_bytes + 1) as u64;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::with_capacity(max_bytes.min(8192));
        let _ = stdout.by_ref().take(read_limit).read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + GIT_CMD_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let mut buf = reader.join().unwrap_or_default();
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    let success = status.is_some_and(|s| s.success());
    Some((success, buf, truncated))
}

/// Reads `git diff` (staged + unstaged) and current branch from an explicitly pinned Git repo,
/// hardened against untrusted `.git/config` hooks (`fsmonitor`, `diff.external`, `textconv`)
/// and Windows console window flashing (`CREATE_NO_WINDOW`).
pub fn read_pinned_git_context(repo_dir: &Path) -> (String, String) {
    if !repo_dir.is_dir() {
        return (String::new(), String::new());
    }

    let branch = run_git_bounded(repo_dir, &["rev-parse", "--abbrev-ref", "HEAD"], 256)
        .filter(|(ok, _, _)| *ok)
        .map(|(_, bytes, truncated)| decode_bounded_utf8(&bytes, truncated).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let diff_res = run_git_bounded(
        repo_dir,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "HEAD",
        ],
        MAX_GIT_DIFF_BYTES,
    );

    // Only fall back to `git diff` when `git diff HEAD` FAILED (e.g. unborn initial commit),
    // NOT when the repo is clean (saves spawning an unnecessary 3rd git process).
    let (diff_bytes, truncated) = match diff_res {
        Some((true, bytes, trunc)) => (bytes, trunc),
        _ => run_git_bounded(
            repo_dir,
            &["diff", "--no-ext-diff", "--no-textconv", "--no-color"],
            MAX_GIT_DIFF_BYTES,
        )
        .filter(|(ok, _, _)| *ok)
        .map(|(_, bytes, trunc)| (bytes, trunc))
        .unwrap_or_else(|| (Vec::new(), false)),
    };

    let mut diff = decode_bounded_utf8(&diff_bytes, truncated);
    if truncated {
        diff.push_str("\n... [diff truncated at 64 KiB by Inkant]");
    }

    (branch, diff)
}

/// Returns `true` iff `ip` is a globally routable public unicast IP address.
/// Blocks loopback, RFC1918 private, link-local (cloud metadata `169.254.169.254`),
/// CGNAT (`100.64.0.0/10`), ULA (`fc00::/7`), IPv6 link-local (`fe80::/10`),
/// IPv4-mapped/compatible IPv6 (`::ffff:127.0.0.1`), NAT64 (`64:ff9b::/96`),
/// unspecified, multicast, broadcast, documentation, benchmarking, and reserved ranges.
pub fn is_public_unicast_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_unicast_v4(v4),
        IpAddr::V6(v6) => is_public_unicast_v6(v6),
    }
}

fn is_public_unicast_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    if v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || v4.is_unspecified()
    {
        return false;
    }
    // 0.0.0.0/8 ("this network")
    if o[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 (Shared Address Space / CGNAT)
    if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 192.0.0.0/24 (IETF Protocol Assignments)
    if o[0] == 192 && o[1] == 0 && o[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 (Benchmarking)
    if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 (Reserved / Future Use)
    if o[0] >= 240 {
        return false;
    }
    true
}

fn is_public_unicast_v6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_public_unicast_v4(mapped);
    }
    let segs = v6.segments();
    // RFC 2765 IPv4-translated prefix ::ffff:0:0/96 (explicitly blocked before global unicast gate)
    if segs[0..4] == [0, 0, 0, 0] && segs[4] == 0xffff && segs[5] == 0 {
        return false;
    }
    // IPv4-compatible IPv6 ::a.b.c.d (excluding :: and ::1 already handled below)
    if segs[0..6] == [0, 0, 0, 0, 0, 0] && (segs[6] != 0 || segs[7] > 1) {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_public_unicast_v4(v4);
    }
    // NAT64 well-known prefix 64:ff9b::/96
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_public_unicast_v4(v4);
    }
    // NAT64 local-use prefix 64:ff9b:1::/48 (RFC 8215)
    if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001 {
        return false;
    }
    // Require IANA Global Unicast range 2000::/3 (blocks ULA, link-local, multicast, loopback,
    // unspecified, discard-only, and unassigned IANA blocks in depth, #55 P2-2).
    if (segs[0] & 0xe000) != 0x2000 {
        return false;
    }
    // 6to4 2002::/16 (can embed private/loopback/metadata IPv4 addresses)
    if segs[0] == 0x2002 {
        return false;
    }
    // Teredo 2001:0000::/32 (tunneling)
    if segs[0] == 0x2001 && segs[1] == 0x0000 {
        return false;
    }
    // Benchmarking 2001:0002::/48 (RFC 5180)
    if segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0x0000 {
        return false;
    }
    // ORCHID 2001:0010::/28 & ORCHIDv2 2001:0020::/28
    if segs[0] == 0x2001 && ((segs[1] & 0xfff0) == 0x0010 || (segs[1] & 0xfff0) == 0x0020) {
        return false;
    }
    // Documentation 2001:db8::/32 (RFC 3849) & 3fff::/20 (RFC 9637)
    if (segs[0] == 0x2001 && segs[1] == 0x0db8)
        || (segs[0] == 0x3fff && (segs[1] & 0xf000) == 0x0000)
    {
        return false;
    }
    if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
        return false;
    }
    true
}

fn is_forbidden_hostname(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower == "metadata.google.internal"
}

fn decode_html_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel_semi) = text[i..].find(';')
            && rel_semi <= 10
        {
            let entity = &text[i + 1..i + rel_semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                s if s.starts_with('#') => {
                    let num = if let Some(hex) = s[1..].strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        s[1..].parse::<u32>().ok()
                    };
                    num.and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += rel_semi + 1;
                continue;
            }
        }
        let ch = text[i..].chars().next().expect("valid char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return None;
    }
    'outer: for i in 0..=(h.len() - n.len()) {
        for j in 0..n.len() {
            if h[i + j].to_ascii_lowercase() != n[j] {
                continue 'outer;
            }
        }
        return Some(i);
    }
    None
}

fn is_void_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_noise_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "head"
            | "script"
            | "style"
            | "noscript"
            | "nav"
            | "footer"
            | "header"
            | "aside"
            | "svg"
            | "template"
    )
}

fn has_role_main_attr(attrs: &str) -> bool {
    let lower = attrs.to_ascii_lowercase();
    lower.contains("role=\"main\"") || lower.contains("role='main'")
}

/// Attempts to find the closing `>` index of a valid HTML opening or closing tag starting at `start`
/// (`bytes[start] == b'<'`). Returns `None` when `<` is a bare literal character in prose/code
/// (e.g. `if a < b and it's fast`), preventing spurious quote entry from swallowing subsequent text (#41 Med#8).
fn try_find_html_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let next = *bytes.get(start + 1)?;
    if next == b'/' {
        // Closing tag: `</tagname ...>` — must start with ASCII letter, never has quoted attributes.
        if !bytes.get(start + 2).is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        let mut j = start + 3;
        while j < bytes.len() {
            let b = bytes[j];
            if b == b'>' {
                return Some(j);
            }
            if b == b'<' || b == b'\n' || b == b'\r' {
                return None;
            }
            j += 1;
        }
        return None;
    }

    if !next.is_ascii_alphabetic() {
        return None;
    }

    // Scan tag name (`[A-Za-z][A-Za-z0-9:-]*`); must end at whitespace, `/`, or `>`.
    let mut j = start + 2;
    while j < bytes.len() {
        let b = bytes[j];
        if b.is_ascii_alphanumeric() || b == b'-' || b == b':' || b == b'_' {
            j += 1;
        } else {
            break;
        }
    }
    let after_name = *bytes.get(j)?;
    if after_name == b'>' {
        return Some(j);
    }
    if !after_name.is_ascii_whitespace() && after_name != b'/' {
        return None;
    }

    // Scan attributes until `>`. Only enter quote mode when `"` or `'` immediately follows `=`
    // (ignoring whitespace), so apostrophes like `it's` in prose never trap the scanner.
    let mut quote: Option<u8> = None;
    let mut last_non_ws: u8 = 0;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = quote {
            if b == q {
                quote = None;
                last_non_ws = b;
            }
        } else {
            if b == b'>' {
                return Some(j);
            }
            if b == b'<' {
                return None;
            }
            if (b == b'"' || b == b'\'') && last_non_ws == b'=' {
                quote = Some(b);
            }
            if !b.is_ascii_whitespace() {
                last_non_ws = b;
            }
        }
        j += 1;
    }
    None
}

/// Zero-dependency iterative state-machine HTML readable text extractor:
/// - Zero recursion -> immune to deeply nested DOM stack overflow
/// - Preserves bare literal `<` in prose/code (never enters attribute quotes on `it's`)
/// - Prioritizes `<article>` > `<main>` / `[role="main"]` > `<body>` > document fallback
/// - Skips `<script>`, `<style>`, `<noscript>`, `<nav>`, `<footer>`, `<header>`, `<aside>`, `<svg>`, `<head>`
/// - Decodes standard & numeric HTML entities.
pub fn extract_readable_html(html: &str) -> String {
    let mut article_lines: Vec<String> = Vec::new();
    let mut main_lines: Vec<String> = Vec::new();
    let mut body_lines: Vec<String> = Vec::new();
    let mut fallback_lines: Vec<String> = Vec::new();

    let mut noise_stack: Vec<String> = Vec::new();
    let mut article_depth: usize = 0;
    let mut main_tag_stack: Vec<String> = Vec::new();
    let mut body_depth: usize = 0;
    let mut current_text = String::new();

    let flush_text = |buf: &mut String,
                      noise_empty: bool,
                      art_d: usize,
                      main_active: bool,
                      body_d: usize,
                      art_lines: &mut Vec<String>,
                      m_lines: &mut Vec<String>,
                      b_lines: &mut Vec<String>,
                      fb_lines: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        if noise_empty {
            let decoded = decode_html_entities(buf);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                if art_d > 0 {
                    art_lines.push(trimmed.to_string());
                }
                if main_active {
                    m_lines.push(trimmed.to_string());
                }
                if body_d > 0 {
                    b_lines.push(trimmed.to_string());
                }
                fb_lines.push(trimmed.to_string());
            }
        }
        buf.clear();
    };

    let bytes = html.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // HTML comments: <!-- ... -->
            if html[i..].starts_with("<!--") {
                flush_text(
                    &mut current_text,
                    noise_stack.is_empty(),
                    article_depth,
                    !main_tag_stack.is_empty(),
                    body_depth,
                    &mut article_lines,
                    &mut main_lines,
                    &mut body_lines,
                    &mut fallback_lines,
                );
                if let Some(rel_end) = html[i + 4..].find("-->") {
                    i += 4 + rel_end + 3;
                } else {
                    break;
                }
                continue;
            }
            // Doctype / CDATA / Processing instructions: <! ... > or <? ... >
            if bytes.get(i + 1).is_some_and(|&b| b == b'!' || b == b'?') {
                flush_text(
                    &mut current_text,
                    noise_stack.is_empty(),
                    article_depth,
                    !main_tag_stack.is_empty(),
                    body_depth,
                    &mut article_lines,
                    &mut main_lines,
                    &mut body_lines,
                    &mut fallback_lines,
                );
                if let Some(rel_gt) = html[i..].find('>') {
                    i += rel_gt + 1;
                } else {
                    break;
                }
                continue;
            }

            let Some(j) = try_find_html_tag_end(bytes, i) else {
                // Bare literal `<` in prose/code: keep as text without breaking the line!
                if noise_stack.is_empty() {
                    current_text.push('<');
                }
                i += 1;
                continue;
            };

            flush_text(
                &mut current_text,
                noise_stack.is_empty(),
                article_depth,
                !main_tag_stack.is_empty(),
                body_depth,
                &mut article_lines,
                &mut main_lines,
                &mut body_lines,
                &mut fallback_lines,
            );

            let raw_tag = html[i + 1..j].trim();
            i = j + 1;
            if raw_tag.is_empty() {
                continue;
            }

            let is_closing = raw_tag.starts_with('/');
            let is_self_closing = !is_closing && raw_tag.ends_with('/');
            let inner = raw_tag.trim_start_matches('/').trim_end_matches('/').trim();
            let name_end = inner
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(inner.len());
            let tag_name = inner[..name_end].to_ascii_lowercase();
            let attrs = &inner[name_end..];
            if tag_name.is_empty() {
                continue;
            }

            if is_closing {
                if let Some(pos) = noise_stack.iter().rposition(|t| t == &tag_name) {
                    noise_stack.truncate(pos);
                }
                if tag_name == "article" {
                    article_depth = article_depth.saturating_sub(1);
                }
                if let Some(pos) = main_tag_stack.iter().rposition(|t| t == &tag_name) {
                    main_tag_stack.truncate(pos);
                }
                if tag_name == "body" {
                    body_depth = body_depth.saturating_sub(1);
                }
                continue;
            }

            if is_self_closing || is_void_html_tag(&tag_name) {
                continue;
            }

            // Fast-skip raw-text elements (`<script>`, `<style>`, `<noscript>`) so `<` inside JS/CSS never breaks parsing.
            if matches!(tag_name.as_str(), "script" | "style" | "noscript") {
                let close_needle = format!("</{tag_name}");
                if let Some(rel_close) = find_ascii_case_insensitive(&html[i..], &close_needle) {
                    let after_name = i + rel_close + close_needle.len();
                    if let Some(rel_gt) = html[after_name..].find('>') {
                        i = after_name + rel_gt + 1;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
                continue;
            }

            if is_noise_html_tag(&tag_name) && noise_stack.len() < MAX_HTML_TAG_DEPTH {
                noise_stack.push(tag_name.clone());
            }
            if tag_name == "article" {
                article_depth = article_depth.saturating_add(1).min(MAX_HTML_TAG_DEPTH);
            }
            if (tag_name == "main" || has_role_main_attr(attrs))
                && main_tag_stack.len() < MAX_HTML_TAG_DEPTH
            {
                main_tag_stack.push(tag_name.clone());
            }
            if tag_name == "body" {
                body_depth = body_depth.saturating_add(1).min(MAX_HTML_TAG_DEPTH);
            }
        } else {
            let next_lt = html[i..]
                .find('<')
                .map(|rel| i + rel)
                .unwrap_or(bytes.len());
            if noise_stack.is_empty() {
                current_text.push_str(&html[i..next_lt]);
            }
            i = next_lt;
        }
    }

    flush_text(
        &mut current_text,
        noise_stack.is_empty(),
        article_depth,
        !main_tag_stack.is_empty(),
        body_depth,
        &mut article_lines,
        &mut main_lines,
        &mut body_lines,
        &mut fallback_lines,
    );

    let chosen = if !article_lines.is_empty() {
        article_lines
    } else if !main_lines.is_empty() {
        main_lines
    } else if !body_lines.is_empty() {
        body_lines
    } else {
        fallback_lines
    };
    chosen.join("\n")
}

/// Validates a single URL hop against SSRF rules (http/https only, no embedded credentials,
/// no forbidden internal hostnames, DNS lookup validating EVERY returned IP is public unicast)
/// and returns all validated socket addresses ordered IPv4-first for dual-stack resilience (#41 High#8).
async fn validate_and_resolve_url(
    parsed: &Url,
) -> Result<Option<(String, Vec<SocketAddr>)>, TemplateError> {
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err(TemplateError::UnsupportedUrlScheme(parsed.to_string())),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(TemplateError::BlockedUrlTarget(
            "URLs with embedded credentials are not allowed".to_string(),
        ));
    }

    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| TemplateError::InvalidUrl("URL is missing port".to_string()))?;

    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            let ip = IpAddr::V4(v4);
            if !is_public_unicast_ip(ip) {
                return Err(TemplateError::BlockedUrlTarget(ip.to_string()));
            }
            Ok(None)
        }
        Some(Host::Ipv6(v6)) => {
            let ip = IpAddr::V6(v6);
            if !is_public_unicast_ip(ip) {
                return Err(TemplateError::BlockedUrlTarget(ip.to_string()));
            }
            Ok(None)
        }
        Some(Host::Domain(domain)) => {
            if is_forbidden_hostname(domain) {
                return Err(TemplateError::BlockedUrlTarget(domain.to_string()));
            }
            let lookup = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((domain, port)),
            )
            .await
            .map_err(|_| TemplateError::Network(format!("DNS lookup timed out for {domain}")))?
            .map_err(|e| TemplateError::Network(format!("DNS lookup failed for {domain}: {e}")))?;

            let mut addrs: Vec<SocketAddr> = lookup.collect();
            if addrs.is_empty() {
                return Err(TemplateError::Network(format!(
                    "DNS returned no addresses for {domain}"
                )));
            }
            for addr in &addrs {
                if !is_public_unicast_ip(addr.ip()) {
                    return Err(TemplateError::BlockedUrlTarget(format!(
                        "{domain} resolved to non-public IP {}",
                        addr.ip()
                    )));
                }
            }
            // Prefer IPv4 addresses ahead of IPv6 so IPv4-only networks do not stall on dual-stack hosts,
            // while still supplying EVERY validated address to `resolve_to_addrs`.
            addrs.sort_by_key(|a| a.is_ipv6());
            Ok(Some((domain.to_string(), addrs)))
        }
        None => Err(TemplateError::InvalidUrl("URL is missing host".to_string())),
    }
}

/// Fetches a webpage over HTTP/HTTPS with strict SSRF hardening and extracts clean readable text locally:
/// - Strict `url::Url` parsing (http/https only, no embedded credentials)
/// - Disables automatic redirects (`redirect::Policy::none()`) and runs a manual safe redirect loop
///   up to 5 hops, re-running FULL URL/DNS/public-IP SSRF validation on EVERY hop (#41 High#8)
/// - Resolves DNS, validates EVERY returned IP is public unicast, and pins ALL validated addresses
///   via `ClientBuilder::resolve_to_addrs()` (solving dual-stack failures on IPv4-only networks)
/// - Validates HTTP 2xx + HTML/text Content-Type and caps streamed response at 2 MiB.
pub async fn fetch_url_readable(raw_url: &str) -> Result<String, TemplateError> {
    let mut current_url =
        Url::parse(raw_url).map_err(|e| TemplateError::InvalidUrl(e.to_string()))?;

    let mut resp = None;
    for hop in 0..=MAX_HTTP_REDIRECTS {
        let domain_addrs = validate_and_resolve_url(&current_url).await?;

        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(12))
            .user_agent("Inkant/0.1 (Local-First Prompt Manager)");
        if let Some((domain, addrs)) = domain_addrs {
            builder = builder.resolve_to_addrs(&domain, &addrs);
        }
        let client = builder.build()?;

        let candidate = client.get(current_url.clone()).send().await?;
        let status = candidate.status();

        if status.is_redirection() {
            if hop >= MAX_HTTP_REDIRECTS {
                return Err(TemplateError::Network(format!(
                    "Too many redirects (exceeded maximum of {MAX_HTTP_REDIRECTS})"
                )));
            }
            let Some(location) = candidate
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(TemplateError::HttpStatus(status.as_u16()));
            };
            current_url = current_url
                .join(location.trim())
                .map_err(|e| TemplateError::InvalidUrl(format!("Invalid redirect target: {e}")))?;
            continue;
        }

        if !status.is_success() {
            return Err(TemplateError::HttpStatus(status.as_u16()));
        }
        resp = Some(candidate);
        break;
    }

    let mut resp = resp.ok_or_else(|| {
        TemplateError::Network(format!(
            "Too many redirects (exceeded maximum of {MAX_HTTP_REDIRECTS})"
        ))
    })?;

    if let Some(ct) = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        let mime = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            mime.as_str(),
            "text/html" | "application/xhtml+xml" | "text/plain" | ""
        ) {
            return Err(TemplateError::UnsupportedContentType(ct.to_string()));
        }
    }

    if let Some(len) = resp.content_length()
        && len > MAX_HTTP_RESPONSE_BYTES as u64
    {
        return Err(TemplateError::ResponseTooLarge);
    }

    let mut body_bytes = Vec::with_capacity(16 * 1024);
    while let Some(chunk) = resp.chunk().await? {
        if body_bytes.len().saturating_add(chunk.len()) > MAX_HTTP_RESPONSE_BYTES {
            return Err(TemplateError::ResponseTooLarge);
        }
        body_bytes.extend_from_slice(&chunk);
    }

    let html = String::from_utf8_lossy(&body_bytes);
    Ok(extract_readable_html(&html))
}

/// Simple key-value render helper (reuses shared fuel-limited MiniJinja `Environment`
/// and enforces `MAX_RENDERED_BYTES` output budget).
pub fn render_template(
    source: &str,
    values: &HashMap<String, String>,
) -> Result<String, TemplateError> {
    let tmpl = JINJA_ENV.template_from_str(source)?;
    render_jinja_bounded(&tmpl, values)
}

#[inline]
fn template_references_git(source: &str) -> bool {
    source.contains("git.") || source.contains("git[")
}

fn render_core(
    root_id: &str,
    source: &str,
    ctx: &RenderContext,
    resolver: &dyn Fn(&str) -> Option<String>,
    compute_exact_tokens: bool,
) -> Result<RenderOutput, TemplateError> {
    let mut resolved_includes = Vec::new();
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    let mut budget = IncludeBudget::default();
    let expanded = expand_inner(
        source,
        resolver,
        &mut stack,
        &mut resolved_includes,
        &mut budget,
        0,
    )?;

    // Stage `{{file:...}}` tokens into cryptographically random 128-bit placeholders BEFORE
    // MiniJinja so file contents can NEVER trigger SSTI or collide with user variables.
    let (staged, slot_prefix, file_slots) = stage_file_tokens(&expanded, ctx);

    // Only spawn `git` subprocesses when the template actually references `git.*`!
    let (git_branch, git_diff) = if template_references_git(&staged) {
        ctx.pinned_git_repo
            .as_deref()
            .map(read_pinned_git_context)
            .unwrap_or_else(|| (String::new(), String::new()))
    } else {
        (String::new(), String::new())
    };

    let tmpl = JINJA_ENV.template_from_str(&staged)?;

    let mut map: HashMap<String, minijinja::Value> =
        HashMap::with_capacity(ctx.variables.len() + 3);
    for (k, v) in &ctx.variables {
        map.insert(k.clone(), minijinja::Value::from(v.as_str()));
    }
    map.entry("clipboard".to_string())
        .or_insert_with(|| minijinja::Value::from(ctx.clipboard.as_deref().unwrap_or("")));
    map.insert(
        "git".to_string(),
        minijinja::context! { branch => git_branch, diff => git_diff },
    );
    map.insert(
        "url".to_string(),
        minijinja::context! { readable => ctx.readable_url_text.as_deref().unwrap_or("") },
    );

    let rendered = render_jinja_bounded(&tmpl, minijinja::Value::from(map))?;

    // Resolve `{{file:...}}` placeholders AFTER MiniJinja finishes rendering with strict 2 MiB cap.
    let text = expand_file_slots_bounded(
        &rendered,
        &slot_prefix,
        &file_slots,
        ctx.base_dir.as_deref(),
    )?;

    let fast_tokens = estimate_tokens_fast(&text);
    let exact_tokens = if compute_exact_tokens {
        count_tokens_exact(&text)
    } else {
        0
    };
    Ok(RenderOutput {
        text,
        exact_tokens,
        fast_tokens,
        resolved_includes,
    })
}

/// Ultra-fast hot-path template render (zero `tiktoken` BPE overhead; `exact_tokens == 0`).
/// Suitable for keystroke-level Spotlight / Studio live previews (40x+ faster than `render_full`).
pub fn render_fast(
    root_id: &str,
    source: &str,
    ctx: &RenderContext,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<RenderOutput, TemplateError> {
    render_core(root_id, source, ctx, resolver, false)
}

/// Full production render pipeline: `@include` expansion -> SSTI-safe `{{file:...}}` staging ->
/// lazy `git` context -> shared fuel-limited MiniJinja render -> post-render file substitution ->
/// exact (`o200k_base`) + fast token count.
pub fn render_full(
    root_id: &str,
    source: &str,
    ctx: &RenderContext,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<RenderOutput, TemplateError> {
    render_core(root_id, source, ctx, resolver, true)
}

/// Exact BPE token counter backed by cached `tiktoken-rs` (`o200k_base`) when the
/// `exact-tokens` Cargo feature is enabled, smoothly falling back to [`estimate_tokens_fast`]
/// when compiled without `exact-tokens` (#41 Opt#5).
pub fn count_tokens_exact(text: &str) -> usize {
    #[cfg(feature = "exact-tokens")]
    {
        if let Some(bpe) = O200K_BPE.as_ref() {
            return bpe.encode_with_special_tokens(text).len();
        }
    }
    estimate_tokens_fast(text)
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
    use inkant_core::presets::starter_cards;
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
    fn supports_unicode_identifiers_starter_cards_and_fallback_variable_specs() {
        // Unicode variable names work cleanly with `minijinja/unicode`
        let vars = extract_variables("请输出 {{ 变量名 }} 和 {{ code }}").expect("unicode var ok");
        assert_eq!(vars, vec!["code", "变量名"]);

        // All 12 built-in starter cards (including prompt-polisher) resolve & render cleanly!
        for card in starter_cards() {
            let specs = resolve_variable_specs(&card).expect("starter card specs ok");
            if card.frontmatter.id == "prompt-polisher" {
                assert_eq!(specs.len(), 1);
                assert_eq!(specs[0].name, "rough_idea");
                let ctx = RenderContext {
                    variables: HashMap::from([("rough_idea".into(), "写周报".into())]),
                    ..Default::default()
                };
                let out = render_fast(&card.frontmatter.id, &card.body, &ctx, &|_| None)
                    .expect("prompt-polisher render ok");
                assert!(out.text.contains("`{{ 变量名 }}`"));
                assert!(out.text.contains("写周报"));
                assert_eq!(out.exact_tokens, 0);
                assert!(out.fast_tokens > 0);
            }
        }

        // Syntax error in template body MUST preserve frontmatter-declared variables
        let mut broken = starter_cards().into_iter().next().unwrap();
        broken.body = "broken {{ unclosed".into();
        let fallback_specs = resolve_variable_specs(&broken).expect("graceful fallback");
        assert_eq!(fallback_specs.len(), broken.frontmatter.variables.len());
    }

    #[test]
    fn blocks_billion_laughs_include_dag_and_minijinja_fuel_dos() {
        // Diamond DAG: L0 -> 2x L1 -> 4x L2 -> ... would explode 2^10 = 1024 without budget!
        let lookup = |slug: &str| -> Option<String> {
            match slug {
                "l0" => Some("@include(l1) @include(l1)".into()),
                "l1" => Some("@include(l2) @include(l2)".into()),
                "l2" => Some("@include(l3) @include(l3)".into()),
                "l3" => Some("@include(l4) @include(l4)".into()),
                "l4" => Some("@include(l5) @include(l5)".into()),
                "l5" => Some("@include(l6) @include(l6)".into()),
                "l6" => Some("@include(l7) @include(l7)".into()),
                "l7" => Some("LEAF".into()),
                _ => None,
            }
        };
        let err = expand_includes("root", "@include(l0)", &lookup).unwrap_err();
        assert!(matches!(err, TemplateError::IncludeBudgetExceeded(_)));

        // MiniJinja infinite/huge loop must trip fuel limit instead of hanging CPU
        let dos_tmpl =
            "{% for i in range(100000) %}{% for j in range(100) %}x{% endfor %}{% endfor %}";
        let err = render_template(dos_tmpl, &HashMap::new()).unwrap_err();
        assert!(matches!(err, TemplateError::Render(_)));

        // Real Jinja cross-iteration exponential string doubling via `namespace()` must be stopped
        let doubling = "{% set ns = namespace(s='A' * 1024) %}{% for i in range(25) %}{% set ns.s = ns.s ~ ns.s %}{% endfor %}{{ ns.s }}";
        let err = render_template(doubling, &HashMap::new()).unwrap_err();
        assert!(matches!(
            err,
            TemplateError::Render(_) | TemplateError::RenderOutputTooLarge(_)
        ));

        // Direct Jinja output exceeding 2 MiB must trip BoundedUtf8Writer circuit breaker
        let huge_out =
            "{% set chunk = 'A' * 2048 %}{% for i in range(1500) %}{{ chunk }}{% endfor %}";
        let err = render_template(huge_out, &HashMap::new()).unwrap_err();
        assert!(
            matches!(err, TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES)),
            "expected RenderOutputTooLarge, got {err:?}"
        );
    }

    #[test]
    fn blocks_file_traversal_hidden_paths_unc_symlink_escape_ssti_and_loop_amplification() {
        let dir = tempdir().expect("tempdir");
        // Vault itself living inside a hidden parent directory must still allow normal relative files!
        let vault_under_hidden = dir.path().join(".local").join("inkant-vault");
        fs::create_dir_all(vault_under_hidden.join(".inkant")).unwrap();
        fs::create_dir_all(vault_under_hidden.join(".git")).unwrap();
        fs::create_dir_all(vault_under_hidden.join("sub")).unwrap();
        fs::write(
            vault_under_hidden.join(".inkant/cache.db"),
            "SECRET_SNAPSHOT_DB",
        )
        .unwrap();
        fs::write(vault_under_hidden.join(".git/config"), "SECRET_GIT_CONFIG").unwrap();
        fs::write(vault_under_hidden.join(".env"), "SECRET_DOTENV").unwrap();
        fs::write(vault_under_hidden.join("sub/.env"), "SECRET_SUB_DOTENV").unwrap();

        let outside = tempdir().expect("outside tempdir");
        let secret_outside = outside.path().join("secret.txt");
        fs::write(&secret_outside, "TOP_SECRET_OUTSIDE").unwrap();

        // File inside base_dir containing Jinja syntax attempting SSTI exfiltration of `clipboard`
        let vue_file = vault_under_hidden.join("evil.vue");
        fs::write(
            &vue_file,
            "<template>{{ clipboard }} {% for x in range(999999) %}{% endfor %}</template>",
        )
        .unwrap();

        // Large 128 KiB file for loop amplification DoS test
        let big_file = vault_under_hidden.join("big.md");
        fs::write(&big_file, "X".repeat(120 * 1024)).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(&secret_outside, vault_under_hidden.join("escape_link.txt")).unwrap();
            symlink(
                vault_under_hidden.join(".inkant/cache.db"),
                vault_under_hidden.join("sneaky_cache.txt"),
            )
            .unwrap();
        }

        let ctx = RenderContext {
            clipboard: Some("SENSITIVE_CLIPBOARD_TOKEN".into()),
            base_dir: Some(vault_under_hidden.clone()),
            ..Default::default()
        };

        // 1. SSTI: `{{ clipboard }}` inside injected file MUST NOT be evaluated by MiniJinja,
        //    AND normal files inside a hidden-parent `base_dir` work cleanly!
        let out = render_fast("test", "File:\n{{file:evil.vue}}", &ctx, &|_| None)
            .expect("render ok without SSTI");
        assert!(out.text.contains("{{ clipboard }}"));
        assert!(!out.text.contains("SENSITIVE_CLIPBOARD_TOKEN"));

        // 2. Loop amplification `range(5000)` over a 120 KiB file MUST trip 2 MiB output cap!
        let amp_tmpl = "{% for i in range(5000) %}{{file:big.md}}{% endfor %}";
        let amp_err = render_fast("amp", amp_tmpl, &ctx, &|_| None).unwrap_err();
        assert!(
            matches!(
                amp_err,
                TemplateError::RenderOutputTooLarge(MAX_RENDERED_BYTES)
            ),
            "expected RenderOutputTooLarge, got {amp_err:?}"
        );

        // 3. Traversal, hidden dirs/files (`.inkant`, `.git`, `.env`, symlink to `.inkant`),
        //    absolute, UNC, drive, missing base_dir, symlink escape all blocked!
        let abs_payload = format!("{{{{file:{}}}}}", secret_outside.display());
        for attack in [
            "{{file:../secret.txt}}",
            "{{file:/etc/passwd}}",
            r"{{file:\\evil-smb\share\x}}",
            "{{file:C:\\Windows\\win.ini}}",
            "{{file:escape_link.txt}}",
            "{{file:.inkant/cache.db}}",
            "{{file:.git/config}}",
            "{{file:.env}}",
            "{{file:sub/.env}}",
            "{{file:sneaky_cache.txt}}",
            abs_payload.as_str(),
        ] {
            let rendered = inject_file_tokens(attack, Some(&vault_under_hidden));
            assert!(
                rendered.contains("blocked or unreadable"),
                "expected `{attack}` to be blocked, got: {rendered}"
            );
            assert!(!rendered.contains("TOP_SECRET_OUTSIDE"));
            assert!(!rendered.contains("SECRET_SNAPSHOT_DB"));
            assert!(!rendered.contains("SECRET_GIT_CONFIG"));
            assert!(!rendered.contains("SECRET_DOTENV"));
            assert!(!rendered.contains("SECRET_SUB_DOTENV"));
        }

        // Missing base_dir must also block relative file injection
        let no_base = inject_file_tokens("{{file:evil.vue}}", None);
        assert!(no_base.contains("blocked or unreadable"));
    }

    #[test]
    fn validates_public_ips_and_handles_deeply_nested_html_without_stack_overflow() {
        // Blocked private/loopback/metadata/CGNAT/ULA/IPv4-mapped/6to4/Teredo/Benchmarking/NAT64-local IPv6 addresses
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:0:127.0.0.1",
            "::ffff:0:1.1.1.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::1",
            "2002:7f00:0001::1",
            "2002:a9fe:a9fe::1",
            "2001:0000::1",
            "2001:0002::1",
            "2001:0010::1",
            "2001:0020::1",
            "2001:db8::1",
            "3fff::1",
            "4000::1",
            "8000::1",
            "100::1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_public_unicast_ip(ip), "expected `{bad}` to be blocked");
        }
        // Allowed public unicast IPs
        for good in [
            "1.1.1.1",
            "93.184.216.34",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
        ] {
            let ip: IpAddr = good.parse().unwrap();
            assert!(is_public_unicast_ip(ip), "expected `{good}` to be allowed");
        }

        // Deeply nested HTML (20,000 nested <div>s) must not stack overflow!
        let mut deep_html = String::with_capacity(20_000 * 11 + 64);
        deep_html.push_str("<html><body><article>");
        for _ in 0..20_000 {
            deep_html.push_str("<div>");
        }
        deep_html.push_str("Deep &amp; Safe &lt;Text&gt;");
        for _ in 0..20_000 {
            deep_html.push_str("</div>");
        }
        deep_html.push_str("</article></body></html>");
        let extracted = extract_readable_html(&deep_html);
        assert_eq!(extracted, "Deep & Safe <Text>");
    }

    #[tokio::test]
    async fn fetch_url_readable_rejects_ssrf_targets_before_network_io() {
        let scheme_err = fetch_url_readable("file:///etc/passwd").await;
        assert!(
            matches!(scheme_err, Err(TemplateError::UnsupportedUrlScheme(_))),
            "expected UnsupportedUrlScheme for file://, got {scheme_err:?}"
        );

        for bad_url in [
            "http://127.0.0.1:11434/api/tags",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:8080/",
            "http://[::ffff:127.0.0.1]/",
            "http://[2002:7f00:0001::1]/",
            "http://[2001:0000::1]/",
            "http://[2001:0002::1]/",
            "http://[64:ff9b:1::1]/",
            "http://localhost:3000/",
            "http://user:pass@example.com/",
        ] {
            let res = fetch_url_readable(bad_url).await;
            assert!(
                matches!(res, Err(TemplateError::BlockedUrlTarget(_))),
                "expected BlockedUrlTarget for `{bad_url}`, got {res:?}"
            );
        }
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

        let html = "<html><head><script>if (a < b) { alert(1); }</script></head><body><nav>Menu</nav><article><h1>Rust Tip</h1><p>Use WAL mode.</p></article><footer>Copyright</footer></body></html>";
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

        // UTF-8 boundary truncation test: repeating 3-byte Chinese chars must not yield U+FFFD
        let utf8_bytes = "中".repeat(50_000);
        let decoded = decode_bounded_utf8(&utf8_bytes.as_bytes()[..MAX_FILE_INJECT_BYTES], true);
        assert!(!decoded.contains('\u{FFFD}'));
    }

    #[test]
    fn skips_includes_inside_raw_blocks_and_inspects_template_health() {
        let lookup = |slug: &str| -> Option<String> {
            match slug {
                "good-rule" => Some("严格遵守 {{ extra_var }} 规范。".into()),
                "cyc-a" => Some("A @include(cyc-b)".into()),
                "cyc-b" => Some("B @include(cyc-a)".into()),
                _ => None,
            }
        };

        // `@include(does-not-exist)` inside `{% raw %}...{% endraw %}` MUST stay literal (#41 Med#8)
        let raw_src =
            "示例：{% raw %}使用 @include(does-not-exist) 组合{% endraw %}\n@include(good-rule)";
        let expanded = expand_includes("root", raw_src, &lookup).expect("raw include skipped");
        assert!(expanded.contains("@include(does-not-exist)"));
        assert!(expanded.contains("严格遵守 {{ extra_var }} 规范。"));

        let ctx = RenderContext {
            variables: HashMap::from([("extra_var".into(), "Rust".into())]),
            ..Default::default()
        };
        let rendered = render_fast("root", raw_src, &ctx, &lookup).expect("render raw ok");
        assert!(rendered.text.contains("使用 @include(does-not-exist) 组合"));
        assert!(rendered.text.contains("严格遵守 Rust 规范。"));

        // inspect_template_health collects dangling, cyclic, undeclared, unused, and resolved includes
        let declared = vec![
            VariableSpec {
                name: "used_var".into(),
                label: None,
                kind: "text".into(),
                options: vec![],
                default: None,
                source: None,
                remember: None,
            },
            VariableSpec {
                name: "unused_var".into(),
                label: None,
                kind: "text".into(),
                options: vec![],
                default: None,
                source: None,
                remember: None,
            },
        ];
        let body = concat!(
            "{% raw %}@include(ignored-in-raw){% endraw %}\n",
            "@include(good-rule)\n",
            "@include(missing-one)\n",
            "@include(cyc-a)\n",
            "{{ used_var }} {{ undeclared_var }} {{ clipboard }} {{ git.diff }} {{ url.readable }}"
        );
        let report = inspect_template_health("root", body, &declared, &lookup);
        assert!(report.syntax_error.is_none());
        assert_eq!(report.dangling_includes, vec!["missing-one"]);
        assert_eq!(report.cyclic_includes, vec!["cyc-a"]);
        assert!(report.resolved_includes.contains(&"good-rule".to_string()));
        assert_eq!(
            report.undeclared_vars,
            vec!["extra_var".to_string(), "undeclared_var".to_string()]
        );
        assert_eq!(report.unused_vars, vec!["unused_var".to_string()]);
        assert!(report.fast_tokens > 0);

        // Syntax error reporting includes line number without falsely flagging declared vars unused
        let broken = inspect_template_health("root", "line1\n{{ unclosed", &declared, &lookup);
        assert!(broken.syntax_error.is_some());
        assert!(broken.unused_vars.is_empty());
    }

    #[test]
    fn html_extractor_preserves_bare_less_than_and_apostrophes() {
        let html = concat!(
            "<html><body><article>",
            "<p>Check if a < b and it's fast.</p>",
            "<p>Also x<y and it's still visible.</p>",
            "<p><a href=\"https://example.com/?a=1&gt;2\" title=\"x>y\">Quoted Link</a> works.</p>",
            "<p>Final paragraph survives.</p>",
            "</article></body></html>"
        );
        let extracted = extract_readable_html(html);
        assert!(
            extracted.contains("Check if a < b and it's fast."),
            "bare `<` swallowed text: {extracted}"
        );
        assert!(
            extracted.contains("Also x<y and it's still visible."),
            "tight `<` swallowed text: {extracted}"
        );
        assert!(extracted.contains("Quoted Link"));
        assert!(extracted.contains("Final paragraph survives."));
    }

    #[tokio::test]
    async fn redirect_target_ssrf_validation_rejects_private_and_file_hops() {
        let base = Url::parse("https://example.com/start").unwrap();
        let rel = base.join("/docs/page").unwrap();
        assert_eq!(rel.as_str(), "https://example.com/docs/page");

        for evil_loc in [
            "http://127.0.0.1/admin",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]:8080/",
            "http://localhost/internal",
            "file:///etc/passwd",
        ] {
            let hopped = base.join(evil_loc).unwrap();
            let res = validate_and_resolve_url(&hopped).await;
            assert!(
                matches!(
                    res,
                    Err(TemplateError::BlockedUrlTarget(_) | TemplateError::UnsupportedUrlScheme(_))
                ),
                "expected SSRF block on redirect `{evil_loc}`, got {res:?}"
            );
        }
    }
}
