//! Core domain models, local-first Markdown + YAML frontmatter I/O,
//! Blake3 self-write deduplication, and SQLite WAL shadow cache management.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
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
            docs.push(PromptDoc::parse_markdown(&path, &raw)?);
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
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_millis(5000))?;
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
            created_at INTEGER NOT NULL
        );
        "#,
    )?;
    Ok(conn)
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
    fn shadow_cache_enables_wal_mode() {
        let dir = tempdir().expect("tempdir");
        let conn = open_shadow_cache(&dir.path().join("cache.db")).expect("open cache");
        let mode: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query journal_mode");
        assert_eq!(mode.to_lowercase(), "wal");
    }
}
