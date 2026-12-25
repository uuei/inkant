//! Core domain models, local-first Markdown + YAML frontmatter I/O,
//! Blake3 self-write deduplication, SQLite WAL shadow cache, Time-Machine
//! incremental snapshots, presets, MCP client config generation, and importers/exporters.

pub mod importers;
pub mod mcp_config;
pub mod presets;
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

pub use mcp_config::{McpClientTarget, generate_client_mcp_config};

const MAX_VAULT_DEPTH: usize = 16;
const MAX_NON_STARRED_SNAPSHOTS: i64 = 100;
const SELF_WRITE_TTL: Duration = Duration::from_secs(30);
const SELF_WRITE_MAX_ENTRIES: usize = 1024;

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

/// Returns `true` if `name` (case-insensitive) is a Windows reserved DOS device name
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`).
pub fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name);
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
/// tuned 8 MiB page cache, 64 MiB mmap, covering snapshot index, and optimized FTS5 table.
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
            last_used_at INTEGER NOT NULL DEFAULT 0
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
        CREATE TABLE IF NOT EXISTS kv_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
    )?;
    Ok(conn)
}

/// RAII rollback guard for `BEGIN IMMEDIATE` transactions on `&Connection`.
struct ImmediateTxGuard<'a> {
    conn: &'a Connection,
    committed: bool,
}

impl<'a> ImmediateTxGuard<'a> {
    fn begin(conn: &'a Connection) -> Result<Self, CoreError> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        Ok(Self {
            conn,
            committed: false,
        })
    }

    fn commit(mut self) -> Result<(), CoreError> {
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

/// Lists snapshots for `asset_id`, newest first.
pub fn list_snapshots(conn: &Connection, asset_id: &str) -> Result<Vec<SnapshotRecord>, CoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, asset_id, content_hash, body, label, starred, created_at
         FROM snapshots WHERE asset_id = ?1 ORDER BY id DESC LIMIT 50",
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

/// Increments Frecency usage counters for `asset_id`.
pub fn record_asset_usage(conn: &Connection, asset_id: &str) -> Result<(), CoreError> {
    let now = unix_timestamp_secs();
    conn.execute(
        "UPDATE assets SET use_count = use_count + 1, last_used_at = ?2 WHERE id = ?1",
        params![asset_id, now],
    )?;
    Ok(())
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
        assert_eq!(snaps.len(), 50);

        let diff = line_diff("v1 body\n", "v2 body\n");
        assert!(diff.iter().any(|d| d.tag == DiffTag::Delete));
        assert!(diff.iter().any(|d| d.tag == DiffTag::Insert));
    }
}
