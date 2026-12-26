//! Core domain models, local-first Markdown + YAML frontmatter I/O,
//! Blake3 self-write deduplication, SQLite WAL shadow cache, Time-Machine
//! incremental snapshots, presets, MCP client config generation, and importers/exporters.

pub mod backup;
pub mod importers;
pub mod mcp_config;
pub mod presets;
pub mod stats;
pub mod watcher;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

pub use backup::{
    BACKUP_SCHEMA_VERSION, BackupAssetEntry, BackupRestoreReport, BackupUsageEntry, ConflictPolicy,
    InkantVaultBackup, MAX_BACKUP_ASSETS, MAX_BACKUP_JSON_BYTES, export_vault_backup,
    restore_vault_backup,
};
pub use mcp_config::{McpClientTarget, generate_client_mcp_config, strip_windows_verbatim_prefix};
pub use stats::{
    DailyUsagePoint, TagCount, TopAssetStat, VaultStats, query_vault_stats, reset_usage_stats,
};

pub(crate) const MAX_VAULT_DEPTH: usize = 16;
const MAX_NON_STARRED_SNAPSHOTS: i64 = 100;
const SELF_WRITE_TTL: Duration = Duration::from_secs(30);
const SELF_WRITE_MAX_ENTRIES: usize = 1024;
const USAGE_DAILY_RETENTION_DAYS: i64 = 30;

/// Errors returned by `inkant-core` storage and parsing operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("YAML frontmatter parse error: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("SQLite shadow cache error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Invalid frontmatter delimiter in {0}")]
    InvalidFrontmatter(PathBuf),
    #[error("Invalid asset ID `{0}`: {1}")]
    InvalidAssetId(String, String),
    #[error("Path escapes target root directory: {0}")]
    PathTraversal(PathBuf),
    #[error("Snapshot #{0} not found")]
    SnapshotNotFound(i64),
}

/// Returns current Unix timestamp in seconds using `std::time::SystemTime` (zero `chrono` dep).
#[inline]
pub(crate) fn unix_timestamp_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Converts days since Unix epoch (`1970-01-01`) to `(year, month, day)` in UTC using
/// Howard Hinnant's pure-integer `civil_from_days` algorithm (zero `chrono` dependency).
#[inline]
pub(crate) fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

#[inline]
pub(crate) fn utc_day_string_from_unix_secs(ts_secs: i64) -> String {
    let (y, m, d) = civil_from_days(ts_secs.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// Returns `true` if `name` (case-insensitive) is a Windows reserved DOS device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`), including trailing
/// space/dot bypasses like `"CON .png"` or `"NUL  .json"` (#55 P1-2).
pub fn is_windows_reserved_name(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches([' ', '.']);
    let upper = base.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates an asset ID across all platforms:
/// - 1..=64 ASCII characters
/// - Only `[A-Za-z0-9_-]`
/// - Rejects Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..9`, `LPT1..9`).
pub fn validate_asset_id(id: &str) -> Result<(), CoreError> {
    if id.is_empty() {
        return Err(CoreError::InvalidAssetId(
            id.to_string(),
            "asset ID must not be empty".to_string(),
        ));
    }
    if id.len() > 64 {
        return Err(CoreError::InvalidAssetId(
            id.to_string(),
            "asset ID must be at most 64 characters".to_string(),
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(CoreError::InvalidAssetId(
            id.to_string(),
            "asset ID may only contain ASCII letters, digits, '_' or '-'".to_string(),
        ));
    }
    if is_windows_reserved_name(id) {
        return Err(CoreError::InvalidAssetId(
            id.to_string(),
            "asset ID collides with a Windows reserved device name".to_string(),
        ));
    }
    Ok(())
}

/// Builds a guaranteed-valid fallback asset ID from a filename stem and content hash.
pub(crate) fn sanitize_fallback_id(stem: &str, seed: &str) -> String {
    let mut slug = String::with_capacity(stem.len().min(48));
    let mut prev_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if !trimmed.is_empty() && validate_asset_id(trimmed).is_ok() {
        trimmed.to_string()
    } else {
        let digest = blake3::hash(format!("{stem}\0{seed}").as_bytes()).to_hex();
        format!("note-{}", &digest[..8])
    }
}

/// Unified AI asset types managed inside an Inkant vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    #[default]
    Prompt,
    Persona,
    Skill,
    Rule,
}

impl AssetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Persona => "persona",
            Self::Skill => "skill",
            Self::Rule => "rule",
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Interactive variable metadata rendered as visual chips in Spotlight & Studio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(rename = "type", default = "default_var_type")]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember: Option<bool>,
}

fn default_var_type() -> String {
    "text".to_string()
}

/// YAML frontmatter header stored at the top of each `.md` asset file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetFrontmatter {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub kind: AssetKind,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub variables: Vec<VariableSpec>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
}

/// Parsed Inkant Markdown asset loaded from disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptDoc {
    pub frontmatter: AssetFrontmatter,
    pub body: String,
    pub path: PathBuf,
    pub content_hash: String,
}

/// Time-Machine historical snapshot entry stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: i64,
    pub asset_id: String,
    pub content_hash: String,
    pub body: String,
    pub label: Option<String>,
    pub starred: bool,
    pub created_at: i64,
}

impl PromptDoc {
    /// Parses a Markdown file with optional YAML frontmatter (`--- ... ---`).
    /// Supports Windows UTF-8 BOM, CRLF/LF line endings (zero-copy on pure LF),
    /// strict standalone `---` closing delimiter matching, empty frontmatter,
    /// and strict asset ID validation.
    pub fn parse_markdown(path: impl Into<PathBuf>, raw: &str) -> Result<Self, CoreError> {
        let path = path.into();
        let without_bom = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
        let normalized: Cow<'_, str> = if without_bom.contains('\r') {
            Cow::Owned(without_bom.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            Cow::Borrowed(without_bom)
        };
        let content_hash = blake3::hash(normalized.as_bytes()).to_hex().to_string();

        let raw_stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("untitled");

        let first_nl = normalized.find('\n');
        let first_line = match first_nl {
            Some(idx) => &normalized[..idx],
            None => normalized.as_ref(),
        };

        if first_line.trim_end_matches([' ', '\t']) == "---" {
            let Some(nl_idx) = first_nl else {
                return Err(CoreError::InvalidFrontmatter(path));
            };
            let rest = &normalized[nl_idx + 1..];

            let mut offset = 0usize;
            let mut closing: Option<(usize, usize)> = None;
            while offset <= rest.len() {
                let tail = &rest[offset..];
                let (line, next_offset) = match tail.find('\n') {
                    Some(rel_nl) => (&tail[..rel_nl], offset + rel_nl + 1),
                    None => (tail, rest.len() + 1),
                };
                if line.trim_end_matches([' ', '\t']) == "---" {
                    closing = Some((offset, next_offset.min(rest.len())));
                    break;
                }
                if next_offset > rest.len() {
                    break;
                }
                offset = next_offset;
            }

            let Some((yaml_end, body_start)) = closing else {
                return Err(CoreError::InvalidFrontmatter(path));
            };

            let yaml_block = rest[..yaml_end].trim_end_matches('\n');
            let body = rest[body_start..].trim_start_matches('\n');

            let frontmatter = if yaml_block.trim().is_empty() {
                AssetFrontmatter {
                    id: sanitize_fallback_id(raw_stem, normalized.as_ref()),
                    title: raw_stem.to_string(),
                    alias: None,
                    kind: AssetKind::Prompt,
                    tags: Vec::new(),
                    description: None,
                    variables: Vec::new(),
                    pinned: false,
                }
            } else {
                let fm: AssetFrontmatter = serde_yaml_ng::from_str(yaml_block)?;
                validate_asset_id(&fm.id)?;
                fm
            };

            return Ok(Self {
                frontmatter,
                body: body.to_string(),
                path,
                content_hash,
            });
        }

        let fallback_id = sanitize_fallback_id(raw_stem, normalized.as_ref());
        Ok(Self {
            frontmatter: AssetFrontmatter {
                id: fallback_id,
                title: raw_stem.to_string(),
                alias: None,
                kind: AssetKind::Prompt,
                tags: Vec::new(),
                description: None,
                variables: Vec::new(),
                pinned: false,
            },
            body: normalized.into_owned(),
            path,
            content_hash,
        })
    }

    /// Serializes this document back to canonical Markdown + YAML frontmatter.
    pub fn to_markdown(&self) -> Result<String, CoreError> {
        let yaml = serde_yaml_ng::to_string(&self.frontmatter)?;
        Ok(format!("---\n{}---\n\n{}", yaml, self.body))
    }
}

fn write_atomic_bytes(target: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let parent_dir = target.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent_dir {
        fs::create_dir_all(parent)?;
    }
    let dir = parent_dir.unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;

    #[cfg(target_os = "windows")]
    {
        const RETRY_DELAYS_MS: [u64; 4] = [15, 30, 60, 120];
        let mut current = tmp;
        for (attempt, delay_ms) in RETRY_DELAYS_MS.iter().enumerate() {
            match current.persist(target) {
                Ok(_) => return Ok(()),
                Err(persist_err) => {
                    let is_transient = persist_err.error.kind()
                        == std::io::ErrorKind::PermissionDenied
                        || matches!(persist_err.error.raw_os_error(), Some(5 | 32));
                    if !is_transient || attempt + 1 == RETRY_DELAYS_MS.len() {
                        return Err(CoreError::Io(persist_err.error));
                    }
                    current = persist_err.file;
                    std::thread::sleep(Duration::from_millis(*delay_ms));
                }
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    {
        tmp.persist(target).map_err(|e| e.error)?;
        Ok(())
    }
}

/// Atomically writes UTF-8 content to `target` using a caller-supplied precomputed
/// Blake3 hex digest, eliminating redundant hashing on tracked-write paths.
pub fn write_atomic_with_hash(
    target: &Path,
    content: &str,
    content_hash: String,
) -> Result<String, CoreError> {
    write_atomic_bytes(target, content.as_bytes())?;
    Ok(content_hash)
}

/// Atomically writes UTF-8 content to `target` using a temp file in the same
/// directory + `sync_all()` + atomic rename, returning its Blake3 hex digest.
pub fn write_atomic(target: &Path, content: &str) -> Result<String, CoreError> {
    let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
    write_atomic_with_hash(target, content, hash)
}

/// Recursively loads all `.md` assets from a vault directory:
/// - Uses `entry.file_type()` to skip symlinks (prevents symlink cycles/escapes)
/// - Bounds recursion depth to 16
/// - Tolerates individual non-UTF-8 or locked files without crashing the whole vault
/// - Deterministically deduplicates duplicate `id`s (case-insensitive) so SQLite never bricks.
pub fn load_vault(root: &Path) -> Result<Vec<PromptDoc>, CoreError> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    collect_markdown_paths(root, 0, &mut paths)?;

    let mut docs = if paths.len() > 64 {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(paths.len().max(1));
        let chunk_size = paths.len().div_ceil(threads).max(1);
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(threads);
            for chunk in paths.chunks(chunk_size) {
                handles.push(s.spawn(move || {
                    let mut local = Vec::with_capacity(chunk.len());
                    for path in chunk {
                        if let Ok(raw) = fs::read_to_string(path)
                            && let Ok(doc) = PromptDoc::parse_markdown(path, &raw)
                        {
                            local.push(doc);
                        }
                    }
                    local
                }));
            }
            let mut merged = Vec::with_capacity(paths.len());
            for h in handles {
                if let Ok(part) = h.join() {
                    merged.extend(part);
                }
            }
            merged
        })
    } else {
        let mut out = Vec::with_capacity(paths.len());
        for path in &paths {
            if let Ok(raw) = fs::read_to_string(path)
                && let Ok(doc) = PromptDoc::parse_markdown(path, &raw)
            {
                out.push(doc);
            }
        }
        out
    };

    // Deterministic priority: shallower paths win over `imported/`/`packs/`, then lexicographic path.
    docs.sort_by(|a, b| {
        let a_id = a.frontmatter.id.to_ascii_lowercase();
        let b_id = b.frontmatter.id.to_ascii_lowercase();
        a_id.cmp(&b_id)
            .then_with(|| {
                a.path
                    .components()
                    .count()
                    .cmp(&b.path.components().count())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut seen_ids: HashSet<String> = HashSet::with_capacity(docs.len());
    docs.retain(|doc| seen_ids.insert(doc.frontmatter.id.to_ascii_lowercase()));
    docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
    Ok(docs)
}

/// File-level validation diagnostic reported by [`scan_vault_raw`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultFileError {
    pub path: PathBuf,
    pub code: String,
    pub message: String,
}

/// Complete non-lossy scan of a vault directory for `inkant validate`, reporting
/// all valid deduplicated documents alongside every file/frontmatter/ID/alias error.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultRawScan {
    pub docs: Vec<PromptDoc>,
    pub file_errors: Vec<VaultFileError>,
    pub total_markdown_files: usize,
}

/// Recursively scans `root` without silently swallowing bad UTF-8, broken YAML/frontmatter,
/// invalid or Windows-reserved IDs, case-insensitive duplicate IDs, or duplicate non-empty aliases.
pub fn scan_vault_raw(root: &Path) -> Result<VaultRawScan, CoreError> {
    if !root.exists() {
        return Ok(VaultRawScan {
            docs: Vec::new(),
            file_errors: Vec::new(),
            total_markdown_files: 0,
        });
    }

    let mut paths = Vec::new();
    collect_markdown_paths(root, 0, &mut paths)?;
    paths.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });

    let total_markdown_files = paths.len();
    let mut parsed_docs: Vec<PromptDoc> = Vec::with_capacity(total_markdown_files);
    let mut file_errors: Vec<VaultFileError> = Vec::new();

    for path in paths {
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(err) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "IO_ERROR".to_string(),
                    message: format!("Failed to read file: {err}"),
                });
                continue;
            }
        };
        let raw = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(err) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "INVALID_UTF8".to_string(),
                    message: format!("Invalid UTF-8 encoding: {err}"),
                });
                continue;
            }
        };
        match PromptDoc::parse_markdown(&path, &raw) {
            Ok(doc) => parsed_docs.push(doc),
            Err(CoreError::InvalidFrontmatter(_)) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "INVALID_FRONTMATTER".to_string(),
                    message: "Unclosed or invalid YAML frontmatter delimiter (`---`)".to_string(),
                });
            }
            Err(CoreError::Yaml(err)) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "INVALID_YAML".to_string(),
                    message: format!("YAML frontmatter parse error: {err}"),
                });
            }
            Err(CoreError::InvalidAssetId(id, reason)) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "INVALID_ASSET_ID".to_string(),
                    message: format!("Invalid asset ID `{id}`: {reason}"),
                });
            }
            Err(err) => {
                file_errors.push(VaultFileError {
                    path,
                    code: "PARSE_ERROR".to_string(),
                    message: err.to_string(),
                });
            }
        }
    }

    // Deterministic priority matches `load_vault`: shallower paths win, then lexicographic path.
    parsed_docs.sort_by(|a, b| {
        a.frontmatter
            .id
            .to_ascii_lowercase()
            .cmp(&b.frontmatter.id.to_ascii_lowercase())
            .then_with(|| {
                a.path
                    .components()
                    .count()
                    .cmp(&b.path.components().count())
            })
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut seen_ids: HashMap<String, PathBuf> = HashMap::with_capacity(parsed_docs.len());
    let mut docs: Vec<PromptDoc> = Vec::with_capacity(parsed_docs.len());
    for doc in parsed_docs {
        let id_ci = doc.frontmatter.id.to_ascii_lowercase();
        if let Some(first_path) = seen_ids.get(&id_ci) {
            file_errors.push(VaultFileError {
                path: doc.path.clone(),
                code: "DUPLICATE_ID".to_string(),
                message: format!(
                    "Duplicate asset ID `{}` (case-insensitive collision with `{}`)",
                    doc.frontmatter.id,
                    first_path.display()
                ),
            });
            continue;
        }
        seen_ids.insert(id_ci, doc.path.clone());
        docs.push(doc);
    }

    // Sort valid docs deterministically by path depth & path to report duplicate aliases cleanly.
    docs.sort_by(|a, b| {
        a.path
            .components()
            .count()
            .cmp(&b.path.components().count())
            .then_with(|| a.path.cmp(&b.path))
    });

    let mut seen_aliases: HashMap<String, (String, PathBuf)> = HashMap::new();
    for doc in &docs {
        if let Some(alias) = doc
            .frontmatter
            .alias
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            let alias_ci = alias.to_ascii_lowercase();
            if let Some((first_id, first_path)) = seen_aliases.get(&alias_ci) {
                file_errors.push(VaultFileError {
                    path: doc.path.clone(),
                    code: "DUPLICATE_ALIAS".to_string(),
                    message: format!(
                        "Duplicate alias `{alias}` on `{}` (already declared by `{first_id}` in `{}`)",
                        doc.frontmatter.id,
                        first_path.display()
                    ),
                });
            } else {
                seen_aliases.insert(alias_ci, (doc.frontmatter.id.clone(), doc.path.clone()));
            }
        }
    }

    docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
    file_errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.code.cmp(&b.code)));

    Ok(VaultRawScan {
        docs,
        file_errors,
        total_markdown_files,
    })
}

fn collect_markdown_paths(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) -> Result<(), CoreError> {
    if depth > MAX_VAULT_DEPTH {
        return Ok(());
    }
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if depth > 0 => {
            let _ = err;
            return Ok(());
        }
        Err(err) => return Err(CoreError::Io(err)),
    };

    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        if file_type.is_dir() {
            if depth < MAX_VAULT_DEPTH {
                collect_markdown_paths(&path, depth + 1, out)?;
            }
        } else if file_type.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Tracks Blake3 digests of self-initiated writes with 30s TTL so file watchers
/// never loop and memory never leaks across long-running sessions.
#[derive(Debug, Default)]
pub struct SelfWriteFilter {
    seen: HashMap<PathBuf, (String, Instant)>,
}

impl SelfWriteFilter {
    fn prune_expired(&mut self, now: Instant) {
        self.seen.retain(|_, (_, recorded_at)| {
            now.saturating_duration_since(*recorded_at) <= SELF_WRITE_TTL
        });
        if self.seen.len() > SELF_WRITE_MAX_ENTRIES {
            let mut keys_by_age: Vec<(PathBuf, Instant)> = self
                .seen
                .iter()
                .map(|(k, (_, ts))| (k.clone(), *ts))
                .collect();
            keys_by_age.sort_by_key(|(_, ts)| *ts);
            let remove_count = self.seen.len() - SELF_WRITE_MAX_ENTRIES;
            for (k, _) in keys_by_age.into_iter().take(remove_count) {
                self.seen.remove(&k);
            }
        }
    }

    /// Returns `true` when there are no active self-write records to match against.
    pub fn is_empty(&mut self) -> bool {
        if self.seen.is_empty() {
            return true;
        }
        self.prune_expired(Instant::now());
        self.seen.is_empty()
    }

    pub fn record(&mut self, path: PathBuf, blake3_hex: String) {
        let now = Instant::now();
        self.prune_expired(now);
        self.seen.insert(path, (blake3_hex, now));
    }

    pub fn remove(&mut self, path: &Path) {
        self.seen.remove(path);
    }

    /// Returns `true` if `content_hash` matches our own last write for `path`.
    pub fn should_ignore(&mut self, path: &Path, content_hash: &str) -> bool {
        self.should_ignore_any(&[path], content_hash)
    }

    /// Checks all candidate keys (e.g. canonical + raw path) and removes ALL matching
    /// keys atomically so dual-key writes never leak orphan entries.
    pub fn should_ignore_any(&mut self, paths: &[&Path], content_hash: &str) -> bool {
        let now = Instant::now();
        self.prune_expired(now);
        let mut matched = false;
        for path in paths {
            if let Some((expected, _)) = self.seen.get(*path)
                && expected == content_hash
            {
                matched = true;
            }
        }
        if matched {
            for path in paths {
                if self
                    .seen
                    .get(*path)
                    .is_some_and(|(expected, _)| expected == content_hash)
                {
                    self.seen.remove(*path);
                }
            }
        }
        matched
    }
}

/// Opens the local disposable SQLite shadow cache in WAL mode with 5s busy timeout,
/// tuned 8 MiB page cache, 64 MiB mmap, covering snapshot index, idempotent column
/// migrations (`pinned`, `chars_saved`, `usage_daily`), and optimized FTS5 table.
pub fn open_shadow_cache(db_path: &Path) -> Result<Connection, CoreError> {
    if let Some(parent) = db_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -8000)?;
    conn.pragma_update(None, "mmap_size", 67_108_864i64)?;
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS assets (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            alias TEXT,
            kind TEXT NOT NULL,
            tags TEXT NOT NULL,
            path TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            use_count INTEGER NOT NULL DEFAULT 0,
            last_used_at INTEGER NOT NULL DEFAULT 0,
            pinned INTEGER NOT NULL DEFAULT 0,
            chars_saved INTEGER NOT NULL DEFAULT 0
        );
        -- Note: keep default `detail=full` alongside `prefix='2 3'`; `detail=column` strips
        -- term frequencies from posting lists, forcing SQLite `bm25()` to re-read and re-tokenize
        -- every matching row's body on every query (~30x latency regression).
        CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
            id UNINDEXED,
            title_tokens,
            body_tokens,
            tags_tokens,
            prefix='2 3'
        );
        CREATE TABLE IF NOT EXISTS snapshots (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            asset_id TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            body TEXT NOT NULL,
            label TEXT,
            starred INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_snapshots_asset_id ON snapshots(asset_id, id DESC);
        CREATE INDEX IF NOT EXISTS idx_snapshots_starred ON snapshots(asset_id, starred DESC, id DESC);
        CREATE TABLE IF NOT EXISTS usage_daily (
            day TEXT PRIMARY KEY,
            uses INTEGER NOT NULL DEFAULT 0,
            chars_saved INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS kv_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
    )?;
    ensure_assets_columns(&conn)?;
    Ok(conn)
}

fn read_table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, CoreError> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&pragma)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = HashSet::new();
    for r in rows {
        cols.insert(r?);
    }
    Ok(cols)
}

/// Idempotently adds newly introduced columns (`pinned`, `chars_saved`) to pre-existing
/// `assets` tables via `PRAGMA table_info(assets)`, serialized under `BEGIN IMMEDIATE`
/// only when a migration is actually required.
fn ensure_assets_columns(conn: &Connection) -> Result<(), CoreError> {
    let existing = read_table_columns(conn, "assets")?;
    let needs_pinned = !existing.contains("pinned");
    let needs_chars_saved = !existing.contains("chars_saved");
    if !needs_pinned && !needs_chars_saved {
        return Ok(());
    }

    let tx = ImmediateTxGuard::begin(conn)?;
    let current = read_table_columns(conn, "assets")?;
    if !current.contains("pinned") {
        conn.execute(
            "ALTER TABLE assets ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !current.contains("chars_saved") {
        conn.execute(
            "ALTER TABLE assets ADD COLUMN chars_saved INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// RAII rollback guard for `BEGIN IMMEDIATE` transactions on `&Connection`.
pub(crate) struct ImmediateTxGuard<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl<'a> ImmediateTxGuard<'a> {
    pub(crate) fn begin(conn: &'a Connection) -> Result<Self, CoreError> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    pub(crate) fn commit(mut self) -> Result<(), CoreError> {
        self.conn.execute_batch("COMMIT")?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for ImmediateTxGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// Records a content-addressed snapshot for `asset_id` inside a `BEGIN IMMEDIATE`
/// transaction (no-op if latest hash matches) and retains at most 100 non-starred
/// snapshots per asset while preserving all starred snapshots.
pub fn record_snapshot(
    conn: &Connection,
    asset_id: &str,
    body: &str,
    label: Option<&str>,
) -> Result<Option<i64>, CoreError> {
    let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
    let tx = ImmediateTxGuard::begin(conn)?;

    let latest_hash: Option<String> = conn
        .query_row(
            "SELECT content_hash FROM snapshots WHERE asset_id = ?1 ORDER BY id DESC LIMIT 1",
            params![asset_id],
            |row| row.get(0),
        )
        .ok();
    if latest_hash.as_deref() == Some(hash.as_str()) {
        tx.commit()?;
        return Ok(None);
    }

    let now = unix_timestamp_secs();
    conn.execute(
        "INSERT INTO snapshots (asset_id, content_hash, body, label, starred, created_at) VALUES (?1, ?2, ?3, ?4, 0, ?5)",
        params![asset_id, hash, body, label, now],
    )?;
    let row_id = conn.last_insert_rowid();

    // Prune older non-starred snapshots beyond retention cap of 100.
    conn.execute(
        "DELETE FROM snapshots
         WHERE asset_id = ?1
           AND starred = 0
           AND id NOT IN (
               SELECT id FROM snapshots
               WHERE asset_id = ?1 AND starred = 0
               ORDER BY id DESC
               LIMIT ?2
           )",
        params![asset_id, MAX_NON_STARRED_SNAPSHOTS],
    )?;

    tx.commit()?;
    Ok(Some(row_id))
}

/// Force-records a named milestone snapshot for `asset_id` with `starred = 1`, even when
/// `body` has the exact same content hash as the most recent snapshot (#54 P2-3).
pub fn record_milestone_snapshot(
    conn: &Connection,
    asset_id: &str,
    body: &str,
    label: &str,
) -> Result<i64, CoreError> {
    let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
    let trimmed_label = label.trim();
    let effective_label = if trimmed_label.is_empty() {
        "里程碑"
    } else {
        trimmed_label
    };
    let now = unix_timestamp_secs();

    let tx = ImmediateTxGuard::begin(conn)?;
    conn.execute(
        "INSERT INTO snapshots (asset_id, content_hash, body, label, starred, created_at)
         VALUES (?1, ?2, ?3, ?4, 1, ?5)",
        params![asset_id, hash, body, effective_label, now],
    )?;
    let row_id = conn.last_insert_rowid();
    tx.commit()?;
    Ok(row_id)
}

/// Lists snapshots for `asset_id`, always retaining ALL starred snapshots plus the 50 most recent
/// snapshots (deduplicated), ordered with starred milestones first then newest first (#41 Med#4).
pub fn list_snapshots(conn: &Connection, asset_id: &str) -> Result<Vec<SnapshotRecord>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, asset_id, content_hash, body, label, starred, created_at
         FROM (
             SELECT id, asset_id, content_hash, body, label, starred, created_at
             FROM snapshots
             WHERE asset_id = ?1 AND starred = 1
             UNION
             SELECT id, asset_id, content_hash, body, label, starred, created_at
             FROM (
                 SELECT id, asset_id, content_hash, body, label, starred, created_at
                 FROM snapshots
                 WHERE asset_id = ?1
                 ORDER BY id DESC
                 LIMIT 50
             )
         )
         ORDER BY starred DESC, id DESC",
    )?;
    let rows = stmt.query_map(params![asset_id], |row| {
        Ok(SnapshotRecord {
            id: row.get(0)?,
            asset_id: row.get(1)?,
            content_hash: row.get(2)?,
            body: row.get(3)?,
            label: row.get(4)?,
            starred: row.get::<_, i64>(5)? != 0,
            created_at: row.get(6)?,
        })
    })?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Marks a snapshot starred or unstarred.
pub fn set_snapshot_starred(
    conn: &Connection,
    snapshot_id: i64,
    starred: bool,
) -> Result<(), CoreError> {
    let changed = conn.execute(
        "UPDATE snapshots SET starred = ?1 WHERE id = ?2",
        params![if starred { 1 } else { 0 }, snapshot_id],
    )?;
    if changed == 0 {
        return Err(CoreError::SnapshotNotFound(snapshot_id));
    }
    Ok(())
}

/// Increments Frecency usage counters and saved-character telemetry for `asset_id`,
/// updating both `assets` and the 30-day UTC `usage_daily` table atomically.
pub fn record_asset_usage_with_chars(
    conn: &Connection,
    asset_id: &str,
    chars_saved: u64,
) -> Result<(), CoreError> {
    let now = unix_timestamp_secs();
    let chars_i64 = chars_saved.min(i64::MAX as u64) as i64;
    let day = utc_day_string_from_unix_secs(now);
    let cutoff_day =
        utc_day_string_from_unix_secs(now.saturating_sub(USAGE_DAILY_RETENTION_DAYS * 86_400));

    let tx = ImmediateTxGuard::begin(conn)?;
    conn.execute(
        "UPDATE assets
         SET use_count = use_count + 1,
             last_used_at = ?2,
             chars_saved = chars_saved + ?3
         WHERE id = ?1",
        params![asset_id, now, chars_i64],
    )?;
    conn.execute(
        "INSERT INTO usage_daily (day, uses, chars_saved)
         VALUES (?1, 1, ?2)
         ON CONFLICT(day) DO UPDATE SET
             uses = uses + 1,
             chars_saved = chars_saved + excluded.chars_saved",
        params![day, chars_i64],
    )?;
    conn.execute(
        "DELETE FROM usage_daily WHERE day < ?1",
        params![cutoff_day],
    )?;
    tx.commit()?;
    Ok(())
}

/// Increments Frecency usage counters for `asset_id` (delegates to [`record_asset_usage_with_chars`] with `0`).
pub fn record_asset_usage(conn: &Connection, asset_id: &str) -> Result<(), CoreError> {
    record_asset_usage_with_chars(conn, asset_id, 0)
}

/// Represents a single line-level diff operation for Time-Machine history comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffTag {
    Equal,
    Insert,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub tag: DiffTag,
    pub text: String,
}

/// Computes a line-level diff between two prompt snapshots.
pub fn line_diff(old: &str, new: &str) -> Vec<DiffLine> {
    similar::TextDiff::from_lines(old, new)
        .iter_all_changes()
        .map(|change| {
            let tag = match change.tag() {
                similar::ChangeTag::Equal => DiffTag::Equal,
                similar::ChangeTag::Insert => DiffTag::Insert,
                similar::ChangeTag::Delete => DiffTag::Delete,
            };
            DiffLine {
                tag,
                text: change.value().to_string(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_asset_ids_strictly() {
        assert!(validate_asset_id("code-review_01").is_ok());
        assert!(validate_asset_id("a").is_ok());
        assert!(validate_asset_id(&"a".repeat(64)).is_ok());

        assert!(validate_asset_id("").is_err());
        assert!(validate_asset_id(&"a".repeat(65)).is_err());
        assert!(validate_asset_id("../evil").is_err());
        assert!(validate_asset_id("/tmp/x").is_err());
        assert!(validate_asset_id("has space").is_err());
        assert!(validate_asset_id("中文id").is_err());
        for reserved in [
            "CON", "con", "Prn", "AUX", "nul", "COM1", "com9", "LPT1", "lpt9",
        ] {
            assert!(
                validate_asset_id(reserved).is_err(),
                "expected reserved name `{reserved}` to fail"
            );
        }
    }

    #[test]
    fn parses_crlf_windows_bom_strict_frontmatter_and_empty_frontmatter() {
        // UTF-8 BOM + CRLF + YAML containing `----` and `---note` inside block scalar
        let raw = "\u{FEFF}---\r\nid: cr\r\ntitle: 代码审查\r\nalias: cr\r\nkind: prompt\r\ntags: [Rust]\r\ndescription: |\r\n  ----\r\n  ---note\r\n---\r\n\r\n请审查 {{ code }}\r\n";
        let doc = PromptDoc::parse_markdown("cr.md", raw).expect("parse BOM + strict delimiter ok");
        assert_eq!(doc.frontmatter.id, "cr");
        assert_eq!(doc.frontmatter.alias.as_deref(), Some("cr"));
        assert!(
            doc.frontmatter
                .description
                .as_deref()
                .unwrap_or("")
                .contains("---note")
        );
        assert_eq!(doc.body.trim(), "请审查 {{ code }}");

        let serialized = doc.to_markdown().expect("serialize ok");
        let reparsed = PromptDoc::parse_markdown("cr.md", &serialized).expect("reparse ok");
        assert_eq!(doc.frontmatter, reparsed.frontmatter);

        // Empty frontmatter should parse cleanly without error
        let empty_fm = "---\n---\n\nJust body";
        let doc_empty = PromptDoc::parse_markdown("my-note.md", empty_fm).expect("empty fm ok");
        assert_eq!(doc_empty.frontmatter.id, "my-note");
        assert_eq!(doc_empty.body, "Just body");

        // Malicious traversal ID inside frontmatter must be rejected
        let evil = "---\nid: ../../etc/passwd\ntitle: Evil\n---\nbody";
        assert!(matches!(
            PromptDoc::parse_markdown("evil.md", evil),
            Err(CoreError::InvalidAssetId(_, _))
        ));
    }

    #[test]
    fn write_atomic_supports_bare_relative_filename_and_precomputed_hash() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("demo.md");
        let content = "hello inkant";
        let pre = blake3::hash(content.as_bytes()).to_hex().to_string();
        let h = write_atomic_with_hash(&target, content, pre.clone()).expect("with hash");
        assert_eq!(h, pre);
        assert_eq!(fs::read_to_string(&target).unwrap(), content);

        // Test bare relative filename (parent() == Some("")) using a unique temp file in cwd or dir
        // Verify parent filter logic via a subdirectory and direct path in cwd-free check:
        let bare_parent = Path::new("AGENTS.md")
            .parent()
            .filter(|p| !p.as_os_str().is_empty());
        assert!(bare_parent.is_none());
    }

    #[test]
    fn load_vault_skips_symlinks_bad_utf8_and_deduplicates_ids() {
        let dir = tempdir().expect("tempdir");
        let primary = dir.path().join("dup.md");
        let sub = dir.path().join("imported");
        fs::create_dir_all(&sub).unwrap();
        let secondary = sub.join("dup-copy.md");

        write_atomic(
            &primary,
            "---\nid: same-id\ntitle: Primary\n---\nprimary body",
        )
        .unwrap();
        write_atomic(
            &secondary,
            "---\nid: SAME-ID\ntitle: Secondary\n---\nsecondary body",
        )
        .unwrap();

        // Invalid UTF-8 file should be skipped gracefully, not crash load_vault
        fs::write(dir.path().join("broken-gbk.md"), [0xFFu8, 0xFE, 0x80, 0x81]).unwrap();

        // Uppercase .MD extension should be loaded
        write_atomic(
            &dir.path().join("UPPER.MD"),
            "---\nid: upper-doc\ntitle: Upper\n---\nupper body",
        )
        .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // Cyclic symlink to root dir must be skipped without stack overflow
            symlink(dir.path(), dir.path().join("loop_link")).unwrap();
        }

        let docs = load_vault(dir.path()).expect("load_vault ok");
        assert_eq!(docs.len(), 2);
        let same = docs.iter().find(|d| d.frontmatter.id == "same-id").unwrap();
        assert_eq!(same.frontmatter.title, "Primary");
        assert!(docs.iter().any(|d| d.frontmatter.id == "upper-doc"));
    }

    #[test]
    fn self_write_filter_breaks_watcher_loop_and_cleans_dual_keys() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("demo.md");
        let alias_path = dir.path().join("./demo.md");
        let hash = write_atomic(&target, "hello inkant").expect("atomic write");

        let mut filter = SelfWriteFilter::default();
        assert!(filter.is_empty());
        filter.record(target.clone(), hash.clone());
        filter.record(alias_path.clone(), hash.clone());
        assert!(!filter.is_empty());

        assert!(filter.should_ignore_any(&[&target, &alias_path], &hash));
        // Both keys must be evicted together — zero leak!
        assert!(filter.is_empty());
        assert!(!filter.should_ignore(&target, &hash));
    }

    #[test]
    fn shadow_cache_enables_wal_prunes_non_starred_snapshots_and_preserves_starred() {
        let dir = tempdir().expect("tempdir");
        let conn = open_shadow_cache(&dir.path().join("cache.db")).expect("open cache");
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");

        let cache_size: i64 = conn
            .pragma_query_value(None, "cache_size", |row| row.get(0))
            .expect("query cache_size");
        assert_eq!(cache_size, -8000);

        let s1 = record_snapshot(&conn, "cr", "v0 starred", Some("star"))
            .unwrap()
            .unwrap();
        set_snapshot_starred(&conn, s1, true).unwrap();
        let dup = record_snapshot(&conn, "cr", "v0 starred", None).unwrap();
        assert!(dup.is_none());

        for i in 1..=115 {
            record_snapshot(&conn, "cr", &format!("body version {i}"), None).unwrap();
        }

        let total_non_starred: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM snapshots WHERE asset_id = 'cr' AND starred = 0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total_non_starred, 100);

        let starred_still_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM snapshots WHERE asset_id = 'cr' AND starred = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(starred_still_exists, 1);

        let snaps = list_snapshots(&conn, "cr").unwrap();
        // 1 early starred snapshot + 50 most recent non-starred snapshots (#41 Med#4)
        assert_eq!(snaps.len(), 51);
        assert_eq!(snaps[0].id, s1);
        assert!(snaps[0].starred);
        assert_eq!(snaps[0].body, "v0 starred");

        let diff = line_diff("v1 body\n", "v2 body\n");
        assert!(diff.iter().any(|d| d.tag == DiffTag::Delete));
        assert!(diff.iter().any(|d| d.tag == DiffTag::Insert));
    }

    #[test]
    fn frontmatter_pinned_and_variable_remember_are_backwards_compatible() {
        let legacy_md = "---\nid: legacy\ntitle: Legacy Card\nvariables:\n  - name: code\n    type: textarea\n---\n\n{{ code }}\n";
        let doc = PromptDoc::parse_markdown("legacy.md", legacy_md).expect("parse legacy");
        assert!(!doc.frontmatter.pinned);
        assert_eq!(doc.frontmatter.variables[0].remember, None);

        // When pinned == false and remember == None, serialization omits both keys
        let out_legacy = doc.to_markdown().expect("serialize legacy");
        assert!(!out_legacy.contains("pinned:"));
        assert!(!out_legacy.contains("remember:"));

        // When set, both round-trip cleanly
        let mut pinned_doc = doc.clone();
        pinned_doc.frontmatter.pinned = true;
        pinned_doc.frontmatter.variables[0].remember = Some(false);
        let out_pinned = pinned_doc.to_markdown().expect("serialize pinned");
        assert!(out_pinned.contains("pinned: true"));
        assert!(out_pinned.contains("remember: false"));

        let reparsed = PromptDoc::parse_markdown("legacy.md", &out_pinned).expect("reparse pinned");
        assert!(reparsed.frontmatter.pinned);
        assert_eq!(reparsed.frontmatter.variables[0].remember, Some(false));
    }

    #[test]
    fn migrates_legacy_shadow_cache_idempotently_and_computes_utc_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(utc_day_string_from_unix_secs(1_798_243_200), "2026-12-26");

        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("legacy.db");

        // Create a legacy v0.1 database WITHOUT `pinned`, `chars_saved`, or `usage_daily`
        {
            let raw = Connection::open(&db_path).unwrap();
            raw.execute_batch(
                "CREATE TABLE assets (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    alias TEXT,
                    kind TEXT NOT NULL,
                    tags TEXT NOT NULL,
                    path TEXT NOT NULL,
                    content_hash TEXT NOT NULL,
                    use_count INTEGER NOT NULL DEFAULT 0,
                    last_used_at INTEGER NOT NULL DEFAULT 0
                );
                INSERT INTO assets (id, title, alias, kind, tags, path, content_hash, use_count, last_used_at)
                VALUES ('old-card', 'Old', 'oc', 'prompt', 'rust', 'old.md', 'h1', 3, 100);",
            )
            .unwrap();
        }

        // Opening twice via open_shadow_cache must migrate cleanly & idempotently
        let conn1 = open_shadow_cache(&db_path).expect("migrate 1");
        drop(conn1);
        let conn2 = open_shadow_cache(&db_path).expect("migrate 2 idempotent");

        record_asset_usage_with_chars(&conn2, "old-card", 420).expect("record chars");
        let (uc, chars, pinned): (i64, i64, i64) = conn2
            .query_row(
                "SELECT use_count, chars_saved, pinned FROM assets WHERE id = 'old-card'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((uc, chars, pinned), (4, 420, 0));

        let daily_uses: i64 = conn2
            .query_row("SELECT SUM(uses) FROM usage_daily", [], |r| r.get(0))
            .unwrap();
        assert_eq!(daily_uses, 1);
    }

    #[test]
    fn scan_vault_raw_reports_all_validation_errors_without_dropping_valid_docs() {
        let dir = tempdir().expect("tempdir");
        write_atomic(
            &dir.path().join("good-a.md"),
            "---\nid: good-a\ntitle: Good A\nalias: ga\n---\nbody A",
        )
        .unwrap();
        write_atomic(
            &dir.path().join("good-b.md"),
            "---\nid: good-b\ntitle: Good B\nalias: GA\n---\nbody B",
        )
        .unwrap();
        let sub = dir.path().join("imported");
        fs::create_dir_all(&sub).unwrap();
        write_atomic(
            &sub.join("dup-a.md"),
            "---\nid: GOOD-A\ntitle: Dup A\n---\ndup body",
        )
        .unwrap();
        fs::write(dir.path().join("bad-utf8.md"), [0xFFu8, 0xFE, 0x80]).unwrap();
        write_atomic(
            &dir.path().join("bad-yaml.md"),
            "---\nid: [broken\n---\nbody",
        )
        .unwrap();
        write_atomic(
            &dir.path().join("bad-id.md"),
            "---\nid: CON\ntitle: Reserved\n---\nbody",
        )
        .unwrap();
        write_atomic(
            &dir.path().join("unclosed.md"),
            "---\nid: unclosed\ntitle: Unclosed\nno closing fence",
        )
        .unwrap();

        let scan = scan_vault_raw(dir.path()).expect("scan_vault_raw ok");
        assert_eq!(scan.total_markdown_files, 7);
        assert_eq!(scan.docs.len(), 2);
        let codes: HashSet<&str> = scan.file_errors.iter().map(|e| e.code.as_str()).collect();
        for expected in [
            "INVALID_UTF8",
            "INVALID_YAML",
            "INVALID_ASSET_ID",
            "INVALID_FRONTMATTER",
            "DUPLICATE_ID",
            "DUPLICATE_ALIAS",
        ] {
            assert!(
                codes.contains(expected),
                "expected error code `{expected}` in {codes:?}"
            );
        }
    }

    #[test]
    fn windows_reserved_name_blocks_trailing_spaces_and_dots() {
        for bad in [
            "CON .png",
            "NUL  .json",
            "aux   .md",
            "com1 .txt",
            "LPT9..md",
            "prn ",
            "CON.",
        ] {
            assert!(
                is_windows_reserved_name(bad),
                "expected `{bad}` to be detected as Windows reserved name"
            );
        }
        for ok in ["console.md", "nullify.png", "com10.md", "my-con.md"] {
            assert!(
                !is_windows_reserved_name(ok),
                "expected `{ok}` to be allowed"
            );
        }
    }

    #[test]
    fn record_milestone_snapshot_forces_starred_labeled_entry_even_on_same_hash() {
        let dir = tempdir().expect("tempdir");
        let conn = open_shadow_cache(&dir.path().join("cache.db")).expect("open cache");

        let body = "稳定版提示词正文 {{ code }}";
        let first = record_snapshot(&conn, "cr", body, None)
            .expect("first snapshot")
            .expect("inserted");
        // Regular record_snapshot deduplicates identical hash
        assert!(
            record_snapshot(&conn, "cr", body, Some("ignored"))
                .unwrap()
                .is_none()
        );

        // Milestone snapshot MUST force-create a new starred row even with identical body!
        let m1 = record_milestone_snapshot(&conn, "cr", body, "v1.0 里程碑")
            .expect("milestone snapshot");
        assert!(m1 > first);

        // Even after 115 more saves, the milestone stays starred & visible at the top!
        for i in 1..=115 {
            record_snapshot(&conn, "cr", &format!("body iteration {i}"), None).unwrap();
        }
        let snaps = list_snapshots(&conn, "cr").unwrap();
        assert_eq!(snaps[0].id, m1);
        assert!(snaps[0].starred);
        assert_eq!(snaps[0].label.as_deref(), Some("v1.0 里程碑"));
        assert_eq!(snaps[0].body, body);
    }
}
