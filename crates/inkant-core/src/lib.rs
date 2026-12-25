//! Core domain models, local-first Markdown + YAML frontmatter I/O,
//! Blake3 self-write deduplication, SQLite WAL shadow cache, Time-Machine
//! incremental snapshots, presets, and importers/exporters.

pub mod importers;
pub mod presets;
pub mod watcher;

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use thiserror::Error;

/// Errors returned by `inkant-core` storage and parsing operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("YAML frontmatter parse error: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("SQLite shadow cache error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Invalid frontmatter delimiter in {0}")]
    InvalidFrontmatter(PathBuf),
    #[error("Snapshot #{0} not found")]
    SnapshotNotFound(i64),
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
    pub fn parse_markdown(path: impl Into<PathBuf>, raw: &str) -> Result<Self, CoreError> {
        let path = path.into();
        let normalized = raw.replace("\r\n", "\n");
        let content_hash = blake3::hash(normalized.as_bytes()).to_hex().to_string();

        if let Some(rest) = normalized.strip_prefix("---\n") {
            if let Some(end_idx) = rest.find("\n---\n").or_else(|| rest.find("\n---")) {
                let yaml_block = &rest[..end_idx];
                let after = &rest[end_idx + 4..];
                let body = after
                    .strip_prefix('\n')
                    .unwrap_or(after)
                    .trim_start_matches('\n');
                let frontmatter: AssetFrontmatter = serde_yaml_ng::from_str(yaml_block)?;
                return Ok(Self {
                    frontmatter,
                    body: body.to_string(),
                    path,
                    content_hash,
                });
            }
            return Err(CoreError::InvalidFrontmatter(path));
        }

        let fallback_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("untitled")
            .to_string();
        Ok(Self {
            frontmatter: AssetFrontmatter {
                id: fallback_id.clone(),
                title: fallback_id,
                alias: None,
                kind: AssetKind::Prompt,
                tags: Vec::new(),
                description: None,
                variables: Vec::new(),
            },
            body: normalized,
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

/// Atomically writes UTF-8 content to `target` using a temp file in the same
/// directory + atomic rename, returning its Blake3 hex digest for watcher dedup.
pub fn write_atomic(target: &Path, content: &str) -> Result<String, CoreError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let dir = target.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(blake3::hash(content.as_bytes()).to_hex().to_string())
}

/// Recursively loads all `.md` assets from a vault directory (skipping hidden folders).
pub fn load_vault(root: &Path) -> Result<Vec<PromptDoc>, CoreError> {
    let mut docs = Vec::new();
    if !root.exists() {
        return Ok(docs);
    }
    walk_dir(root, &mut docs)?;
    docs.sort_by(|a, b| a.frontmatter.id.cmp(&b.frontmatter.id));
    Ok(docs)
}

fn walk_dir(dir: &Path, docs: &mut Vec<PromptDoc>) -> Result<(), CoreError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        if path.is_dir() {
            walk_dir(&path, docs)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            let raw = fs::read_to_string(&path)?;
            if let Ok(doc) = PromptDoc::parse_markdown(&path, &raw) {
                docs.push(doc);
            }
        }
    }
    Ok(())
}

/// Tracks Blake3 digests of self-initiated writes so file watchers never loop.
#[derive(Debug, Default)]
pub struct SelfWriteFilter {
    seen: HashMap<PathBuf, String>,
}

impl SelfWriteFilter {
    pub fn record(&mut self, path: PathBuf, blake3_hex: String) {
        self.seen.insert(path, blake3_hex);
    }

    /// Returns `true` if `content_hash` matches our own last write for `path`.
    pub fn should_ignore(&mut self, path: &Path, content_hash: &str) -> bool {
        if let Some(expected) = self.seen.get(path)
            && expected == content_hash
        {
            self.seen.remove(path);
            return true;
        }
        false
    }
}

/// Opens the local disposable SQLite shadow cache in WAL mode with 5s busy timeout
/// so desktop + `inkant mcp` processes can share it concurrently without `SQLITE_BUSY`.
pub fn open_shadow_cache(db_path: &Path) -> Result<Connection, CoreError> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(db_path)?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -64000)?;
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
        CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
            id UNINDEXED,
            title_tokens,
            body_tokens,
            tags_tokens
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
        CREATE INDEX IF NOT EXISTS idx_snapshots_asset ON snapshots(asset_id, created_at DESC);
        CREATE TABLE IF NOT EXISTS kv_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        "#,
    )?;
    Ok(conn)
}

/// Records a content-addressed snapshot for `asset_id` (no-op if latest hash matches).
pub fn record_snapshot(
    conn: &Connection,
    asset_id: &str,
    body: &str,
    label: Option<&str>,
) -> Result<Option<i64>, CoreError> {
    let hash = blake3::hash(body.as_bytes()).to_hex().to_string();
    let latest_hash: Option<String> = conn
        .query_row(
            "SELECT content_hash FROM snapshots WHERE asset_id = ?1 ORDER BY id DESC LIMIT 1",
            params![asset_id],
            |row| row.get(0),
        )
        .ok();
    if latest_hash.as_deref() == Some(hash.as_str()) {
        return Ok(None);
    }
    let now = Utc::now().timestamp();
    conn.execute(
        "INSERT INTO snapshots (asset_id, content_hash, body, label, starred, created_at) VALUES (?1, ?2, ?3, ?4, 0, ?5)",
        params![asset_id, hash, body, label, now],
    )?;
    Ok(Some(conn.last_insert_rowid()))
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
    let now = Utc::now().timestamp();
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
    fn parses_crlf_windows_markdown_and_roundtrips() {
        let raw = "---\r\nid: cr\r\ntitle: 代码审查\r\nalias: cr\r\nkind: prompt\r\ntags: [Rust]\r\n---\r\n\r\n请审查 {{ code }}\r\n";
        let doc = PromptDoc::parse_markdown("cr.md", raw).expect("parse ok");
        assert_eq!(doc.frontmatter.id, "cr");
        assert_eq!(doc.frontmatter.alias.as_deref(), Some("cr"));
        assert_eq!(doc.body.trim(), "请审查 {{ code }}");

        let serialized = doc.to_markdown().expect("serialize ok");
        let reparsed = PromptDoc::parse_markdown("cr.md", &serialized).expect("reparse ok");
        assert_eq!(doc.frontmatter, reparsed.frontmatter);
    }

    #[test]
    fn self_write_filter_breaks_watcher_loop() {
        let dir = tempdir().expect("tempdir");
        let target = dir.path().join("demo.md");
        let hash = write_atomic(&target, "hello inkant").expect("atomic write");

        let mut filter = SelfWriteFilter::default();
        filter.record(target.clone(), hash.clone());
        assert!(filter.should_ignore(&target, &hash));
        assert!(!filter.should_ignore(&target, &hash));
    }

    #[test]
    fn shadow_cache_enables_wal_and_dedups_snapshots() {
        let dir = tempdir().expect("tempdir");
        let conn = open_shadow_cache(&dir.path().join("cache.db")).expect("open cache");
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");

        let s1 = record_snapshot(&conn, "cr", "v1 body", Some("initial")).unwrap();
        assert!(s1.is_some());
        let dup = record_snapshot(&conn, "cr", "v1 body", None).unwrap();
        assert!(dup.is_none());
        let s2 = record_snapshot(&conn, "cr", "v2 body", Some("refined")).unwrap();
        assert!(s2.is_some());

        set_snapshot_starred(&conn, s2.unwrap(), true).unwrap();
        let snaps = list_snapshots(&conn, "cr").unwrap();
        assert_eq!(snaps.len(), 2);
        assert!(snaps[0].starred);

        let diff = line_diff("v1 body\n", "v2 body\n");
        assert!(diff.iter().any(|d| d.tag == DiffTag::Delete));
        assert!(diff.iter().any(|d| d.tag == DiffTag::Insert));
    }
}
