//! Single-file offline JSON backup & hardened atomic restore for Inkant vaults.
//!
//! Security & integrity invariants:
//! - Hard 32 MiB input JSON cap and 2,000-asset cap
//! - Strict `validate_asset_id` + relative path traversal / hidden-dir / Windows reserved name guards
//! - Full pre-validation of EVERY asset before any disk write occurs
//! - Automatic `record_snapshot` Time-Machine safety net before `ConflictPolicy::Overwrite`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::{
    CoreError, ImmediateTxGuard, MAX_VAULT_DEPTH, PromptDoc, is_windows_reserved_name, load_vault,
    record_snapshot, unix_timestamp_secs, validate_asset_id, write_atomic,
};

/// Current single-file JSON backup schema version.
pub const BACKUP_SCHEMA_VERSION: u32 = 1;
/// Hard input size cap (32 MiB) for backup restoration.
pub const MAX_BACKUP_JSON_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of assets permitted in a single backup payload.
pub const MAX_BACKUP_ASSETS: usize = 2_000;

/// One Markdown asset entry serialized inside [`InkantVaultBackup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAssetEntry {
    pub id: String,
    pub rel_path: String,
    pub markdown: String,
    pub content_hash: String,
}

/// Optional per-asset local usage stats preserved across vault migration/restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupUsageEntry {
    pub use_count: u64,
    pub last_used_at: i64,
    #[serde(default)]
    pub chars_saved: u64,
}

/// Portable single-file JSON backup protocol for an entire Inkant vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InkantVaultBackup {
    pub schema_version: u32,
    pub exported_at: u64,
    pub inkant_version: String,
    pub assets: Vec<BackupAssetEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_stats: Option<HashMap<String, BackupUsageEntry>>,
}

/// Conflict resolution strategy when restoring an asset whose ID or path already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    #[default]
    Skip,
    Rename,
    Overwrite,
}

impl ConflictPolicy {
    /// Parses `"skip"`, `"rename"`, or `"overwrite"` (case-insensitive).
    pub fn parse_str(raw: &str) -> Result<Self, CoreError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "skip" => Ok(Self::Skip),
            "rename" => Ok(Self::Rename),
            "overwrite" => Ok(Self::Overwrite),
            other => Err(CoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unsupported conflict policy `{other}` (expected skip|rename|overwrite)"),
            ))),
        }
    }
}

/// Summary report returned after restoring an [`InkantVaultBackup`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BackupRestoreReport {
    pub imported: usize,
    pub created: usize,
    pub skipped: usize,
    pub renamed: usize,
    pub overwritten: usize,
    pub snapshotted: usize,
    pub total: usize,
    pub restored_ids: Vec<String>,
}

fn invalid_backup(msg: impl Into<String>) -> CoreError {
    CoreError::Io(io::Error::new(io::ErrorKind::InvalidData, msg.into()))
}

fn normalize_rel_path_slashes(vault_root: &Path, full_path: &Path) -> String {
    let stripped = if let Ok(r) = full_path.strip_prefix(vault_root) {
        r.to_path_buf()
    } else if let (Ok(cr), Ok(cp)) = (fs::canonicalize(vault_root), fs::canonicalize(full_path))
        && let Ok(r) = cp.strip_prefix(&cr)
    {
        r.to_path_buf()
    } else {
        full_path
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("asset.md"))
    };

    stripped
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Strictly validates a backup asset relative path:
/// - Non-empty, no NUL bytes, no `:`, no leading `/` or `\`
/// - Every path segment is non-empty, not `.` or `..`, not hidden (leading `.`),
///   and not a Windows reserved device name (`CON`, `NUL`, `COM1`, etc.)
/// - Depth `<= MAX_VAULT_DEPTH` and final file ends with `.md` (case-insensitive).
fn validate_backup_rel_path(raw_rel: &str) -> Result<PathBuf, CoreError> {
    let trimmed = raw_rel.trim();
    if trimmed.is_empty() {
        return Err(invalid_backup("backup asset has empty rel_path"));
    }
    if trimmed.contains('\0') {
        return Err(invalid_backup("backup rel_path contains NUL byte"));
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with(r"\\")
        || trimmed.contains(':')
    {
        return Err(CoreError::PathTraversal(PathBuf::from(trimmed)));
    }

    let mut clean = PathBuf::new();
    let mut segments: Vec<&str> = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(CoreError::PathTraversal(PathBuf::from(trimmed)));
        }
        if seg.starts_with('.') {
            return Err(invalid_backup(format!(
                "backup rel_path `{trimmed}` enters a hidden file or directory"
            )));
        }
        if is_windows_reserved_name(seg) {
            return Err(invalid_backup(format!(
                "backup rel_path `{trimmed}` uses Windows reserved name `{seg}`"
            )));
        }
        segments.push(seg);
        clean.push(seg);
    }

    if segments.is_empty() || segments.len() > MAX_VAULT_DEPTH + 1 {
        return Err(invalid_backup(format!(
            "backup rel_path `{trimmed}` exceeds allowed vault depth"
        )));
    }

    let last = segments.last().copied().unwrap_or("");
    if !last.to_ascii_lowercase().ends_with(".md") || last.len() <= 3 {
        return Err(invalid_backup(format!(
            "backup rel_path `{trimmed}` must end with a `.md` filename"
        )));
    }

    for comp in Path::new(trimmed).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(CoreError::PathTraversal(PathBuf::from(trimmed)));
        }
    }

    Ok(clean)
}

fn ensure_no_symlink_on_dest(vault_root: &Path, rel_path: &Path) -> Result<(), CoreError> {
    let mut cur = vault_root.to_path_buf();
    for comp in rel_path.components() {
        if let Component::Normal(seg) = comp {
            cur.push(seg);
            if let Ok(meta) = fs::symlink_metadata(&cur)
                && meta.file_type().is_symlink()
            {
                return Err(CoreError::PathTraversal(cur));
            }
        }
    }
    Ok(())
}

fn pick_renamed_id(base_id: &str, used_ids_ci: &mut HashSet<String>) -> String {
    for n in 1usize.. {
        let suffix = if n == 1 {
            "-restored".to_string()
        } else {
            format!("-restored-{n}")
        };
        let max_prefix = 64usize.saturating_sub(suffix.len());
        let prefix = base_id[..base_id.len().min(max_prefix)].trim_end_matches('-');
        let candidate = if prefix.is_empty() {
            format!("asset{suffix}")
        } else {
            format!("{prefix}{suffix}")
        };
        if validate_asset_id(&candidate).is_ok()
            && used_ids_ci.insert(candidate.to_ascii_lowercase())
        {
            return candidate;
        }
    }
    unreachable!()
}

fn pick_renamed_rel_path(
    orig_rel: &Path,
    new_id: &str,
    vault_root: &Path,
    used_paths_ci: &mut HashSet<String>,
) -> PathBuf {
    let is_skill_file = orig_rel
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"));

    for attempt in 0usize.. {
        let candidate = if is_skill_file {
            if attempt == 0 {
                PathBuf::from("skills").join(new_id).join("SKILL.md")
            } else {
                PathBuf::from("skills")
                    .join(format!("{new_id}-{attempt}"))
                    .join("SKILL.md")
            }
        } else {
            let parent = orig_rel
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf);
            let filename = if attempt == 0 {
                format!("{new_id}.md")
            } else {
                format!("{new_id}-{attempt}.md")
            };
            match parent {
                Some(p) => p.join(filename),
                None => PathBuf::from(filename),
            }
        };

        let key = candidate
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !used_paths_ci.contains(&key) && !vault_root.join(&candidate).exists() {
            used_paths_ci.insert(key);
            return candidate;
        }
    }
    unreachable!()
}

/// Exports the entire local Markdown vault (and optional SQLite usage stats) into a
/// portable single-file [`InkantVaultBackup`] structure.
pub fn export_vault_backup(
    vault_root: &Path,
    conn_opt: Option<&Connection>,
) -> Result<InkantVaultBackup, CoreError> {
    let docs = load_vault(vault_root)?;
    if docs.len() > MAX_BACKUP_ASSETS {
        return Err(invalid_backup(format!(
            "vault contains {} assets, exceeding backup limit of {MAX_BACKUP_ASSETS}",
            docs.len()
        )));
    }

    let mut assets = Vec::with_capacity(docs.len());
    for doc in &docs {
        let rel_path = normalize_rel_path_slashes(vault_root, &doc.path);
        let markdown = match fs::read_to_string(&doc.path) {
            Ok(raw) => raw,
            Err(_) => doc.to_markdown()?,
        };
        assets.push(BackupAssetEntry {
            id: doc.frontmatter.id.clone(),
            rel_path,
            markdown,
            content_hash: doc.content_hash.clone(),
        });
    }

    let usage_stats = if let Some(conn) = conn_opt {
        let mut map = HashMap::new();
        let mut stmt = conn.prepare(
            "SELECT id, use_count, last_used_at, chars_saved
             FROM assets
             WHERE use_count > 0 OR chars_saved > 0",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                BackupUsageEntry {
                    use_count: row.get::<_, i64>(1)?.max(0) as u64,
                    last_used_at: row.get::<_, i64>(2)?,
                    chars_saved: row.get::<_, i64>(3)?.max(0) as u64,
                },
            ))
        })?;
        for row in rows {
            let (id, entry) = row?;
            map.insert(id, entry);
        }
        Some(map)
    } else {
        None
    };

    Ok(InkantVaultBackup {
        schema_version: BACKUP_SCHEMA_VERSION,
        exported_at: unix_timestamp_secs().max(0) as u64,
        inkant_version: env!("CARGO_PKG_VERSION").to_string(),
        assets,
        usage_stats,
    })
}

struct PlannedWrite {
    original_id: String,
    final_doc: PromptDoc,
    dest_path: PathBuf,
    markdown: String,
    snapshot_before_overwrite: Option<(String, String)>,
}

/// Validates and restores a single-file JSON backup into `vault_root`.
///
/// Every asset in the JSON payload is fully validated (size <= 32 MiB, count <= 2,000,
/// strict ID & relative-path security, valid Markdown/YAML frontmatter) BEFORE a single
/// file is written to disk. Under [`ConflictPolicy::Overwrite`], existing asset bodies are
/// snapshotted into Time-Machine before replacement whenever `conn_opt` is provided.
pub fn restore_vault_backup(
    json_str: &str,
    vault_root: &Path,
    conn_opt: Option<&Connection>,
    conflict: ConflictPolicy,
) -> Result<BackupRestoreReport, CoreError> {
    if json_str.len() > MAX_BACKUP_JSON_BYTES {
        return Err(invalid_backup(format!(
            "backup JSON exceeds {MAX_BACKUP_JSON_BYTES} byte limit"
        )));
    }

    let cleaned = json_str.strip_prefix('\u{FEFF}').unwrap_or(json_str);
    let backup: InkantVaultBackup = serde_json::from_str(cleaned)?;

    if backup.schema_version != BACKUP_SCHEMA_VERSION {
        return Err(invalid_backup(format!(
            "unsupported backup schema_version {} (expected {BACKUP_SCHEMA_VERSION})",
            backup.schema_version
        )));
    }
    if backup.assets.len() > MAX_BACKUP_ASSETS {
        return Err(invalid_backup(format!(
            "backup contains {} assets, exceeding maximum {MAX_BACKUP_ASSETS}",
            backup.assets.len()
        )));
    }

    // Phase 1: Full pre-validation of every asset in the backup before ANY disk mutation.
    let mut validated: Vec<(BackupAssetEntry, PromptDoc, PathBuf)> =
        Vec::with_capacity(backup.assets.len());
    let mut batch_ids_ci: HashSet<String> = HashSet::with_capacity(backup.assets.len());
    let mut batch_paths_ci: HashSet<String> = HashSet::with_capacity(backup.assets.len());

    for entry in backup.assets {
        validate_asset_id(&entry.id)?;
        let id_ci = entry.id.to_ascii_lowercase();
        if !batch_ids_ci.insert(id_ci) {
            return Err(invalid_backup(format!(
                "backup contains duplicate asset ID `{}`",
                entry.id
            )));
        }

        let clean_rel = validate_backup_rel_path(&entry.rel_path)?;
        let rel_ci = clean_rel
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !batch_paths_ci.insert(rel_ci) {
            return Err(invalid_backup(format!(
                "backup contains duplicate rel_path `{}`",
                entry.rel_path
            )));
        }

        let parsed = PromptDoc::parse_markdown(&clean_rel, &entry.markdown)?;
        validate_asset_id(&parsed.frontmatter.id)?;
        if !parsed.frontmatter.id.eq_ignore_ascii_case(&entry.id) {
            return Err(invalid_backup(format!(
                "backup entry ID `{}` does not match frontmatter ID `{}`",
                entry.id, parsed.frontmatter.id
            )));
        }
        validated.push((entry, parsed, clean_rel));
    }

    // Phase 2: Load current vault state and plan every write deterministically in memory.
    let existing_docs = load_vault(vault_root)?;
    let mut existing_by_id_ci: HashMap<String, PromptDoc> =
        HashMap::with_capacity(existing_docs.len());
    let mut used_ids_ci: HashSet<String> =
        HashSet::with_capacity(existing_docs.len() + validated.len());
    let mut used_paths_ci: HashSet<String> =
        HashSet::with_capacity(existing_docs.len() + validated.len());

    for doc in existing_docs {
        let rel_norm = normalize_rel_path_slashes(vault_root, &doc.path).to_ascii_lowercase();
        used_paths_ci.insert(rel_norm);
        let id_ci = doc.frontmatter.id.to_ascii_lowercase();
        used_ids_ci.insert(id_ci.clone());
        existing_by_id_ci.insert(id_ci, doc);
    }

    let mut report = BackupRestoreReport {
        total: validated.len(),
        ..Default::default()
    };
    let mut plan: Vec<PlannedWrite> = Vec::with_capacity(validated.len());

    for (entry, mut doc, clean_rel) in validated {
        let id_ci = entry.id.to_ascii_lowercase();
        let rel_ci = clean_rel
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let existing_match = existing_by_id_ci.get(&id_ci);
        let default_dest = vault_root.join(&clean_rel);
        let has_conflict =
            existing_match.is_some() || used_paths_ci.contains(&rel_ci) || default_dest.exists();

        if !has_conflict {
            ensure_no_symlink_on_dest(vault_root, &clean_rel)?;
            used_ids_ci.insert(id_ci);
            used_paths_ci.insert(rel_ci);
            doc.path = default_dest.clone();
            report.created += 1;
            report.imported += 1;
            plan.push(PlannedWrite {
                original_id: entry.id,
                final_doc: doc,
                dest_path: default_dest,
                markdown: entry.markdown,
                snapshot_before_overwrite: None,
            });
            continue;
        }

        match conflict {
            ConflictPolicy::Skip => {
                report.skipped += 1;
            }
            ConflictPolicy::Rename => {
                let new_id = pick_renamed_id(&entry.id, &mut used_ids_ci);
                let new_rel =
                    pick_renamed_rel_path(&clean_rel, &new_id, vault_root, &mut used_paths_ci);
                ensure_no_symlink_on_dest(vault_root, &new_rel)?;
                doc.frontmatter.id = new_id;
                let dest = vault_root.join(&new_rel);
                doc.path = dest.clone();
                let serialized = doc.to_markdown()?;
                report.renamed += 1;
                report.imported += 1;
                plan.push(PlannedWrite {
                    original_id: entry.id,
                    final_doc: doc,
                    dest_path: dest,
                    markdown: serialized,
                    snapshot_before_overwrite: None,
                });
            }
            ConflictPolicy::Overwrite => {
                let (dest, snapshot_info) = if let Some(existing) = existing_match {
                    let target = if existing.path.starts_with(vault_root) {
                        existing.path.clone()
                    } else {
                        ensure_no_symlink_on_dest(vault_root, &clean_rel)?;
                        default_dest.clone()
                    };
                    (
                        target,
                        Some((existing.frontmatter.id.clone(), existing.body.clone())),
                    )
                } else {
                    ensure_no_symlink_on_dest(vault_root, &clean_rel)?;
                    let existing_body = fs::read_to_string(&default_dest)
                        .ok()
                        .and_then(|raw| PromptDoc::parse_markdown(&default_dest, &raw).ok())
                        .map(|d| (d.frontmatter.id, d.body));
                    (default_dest.clone(), existing_body)
                };

                if let Ok(meta) = fs::symlink_metadata(&dest)
                    && meta.file_type().is_symlink()
                {
                    return Err(CoreError::PathTraversal(dest));
                }

                doc.path = dest.clone();
                report.overwritten += 1;
                report.imported += 1;
                plan.push(PlannedWrite {
                    original_id: entry.id,
                    final_doc: doc,
                    dest_path: dest,
                    markdown: entry.markdown,
                    snapshot_before_overwrite: snapshot_info,
                });
            }
        }
    }

    // Phase 3: Commit planned writes (snapshot existing versions before Overwrite).
    if !plan.is_empty() {
        fs::create_dir_all(vault_root)?;
    }
    for item in &plan {
        if let Some(conn) = conn_opt
            && let Some((ref old_id, ref old_body)) = item.snapshot_before_overwrite
            && record_snapshot(conn, old_id, old_body, Some("恢复备份前自动留存"))?.is_some()
        {
            report.snapshotted += 1;
        }
        write_atomic(&item.dest_path, &item.markdown)?;
        report
            .restored_ids
            .push(item.final_doc.frontmatter.id.clone());
    }

    // Phase 4: Restore optional usage stats into SQLite cache while keeping FTS5 sync accurate.
    if let (Some(conn), Some(usage_stats)) = (conn_opt, &backup.usage_stats) {
        let to_apply: Vec<(&PromptDoc, &BackupUsageEntry)> = plan
            .iter()
            .filter_map(|item| {
                usage_stats
                    .get(&item.original_id)
                    .map(|u| (&item.final_doc, u))
            })
            .collect();

        if !to_apply.is_empty() {
            let tx = ImmediateTxGuard::begin(conn)?;
            for (doc, u) in to_apply {
                let updated = conn.execute(
                    "UPDATE assets
                     SET use_count = MAX(use_count, ?2),
                         last_used_at = MAX(last_used_at, ?3),
                         chars_saved = MAX(chars_saved, ?4),
                         pinned = ?5
                     WHERE id = ?1",
                    params![
                        doc.frontmatter.id,
                        u.use_count.min(i64::MAX as u64) as i64,
                        u.last_used_at,
                        u.chars_saved.min(i64::MAX as u64) as i64,
                        if doc.frontmatter.pinned { 1 } else { 0 },
                    ],
                )?;
                if updated == 0 {
                    // Insert with empty `content_hash` so the next `SearchEngine::sync_index`
                    // indexes the document into FTS5 while preserving these usage counters.
                    let tags_joined = doc.frontmatter.tags.join(",");
                    conn.execute(
                        "INSERT INTO assets (id, title, alias, kind, tags, path, content_hash, use_count, last_used_at, pinned, chars_saved)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?10)",
                        params![
                            doc.frontmatter.id,
                            doc.frontmatter.title,
                            doc.frontmatter.alias,
                            doc.frontmatter.kind.as_str(),
                            tags_joined,
                            doc.path.to_string_lossy().as_ref(),
                            u.use_count.min(i64::MAX as u64) as i64,
                            u.last_used_at,
                            if doc.frontmatter.pinned { 1 } else { 0 },
                            u.chars_saved.min(i64::MAX as u64) as i64,
                        ],
                    )?;
                }
            }
            tx.commit()?;
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::seed_starter_vault;
    use crate::{list_snapshots, open_shadow_cache, record_asset_usage_with_chars};
    use tempfile::tempdir;

    #[test]
    fn exports_and_restores_with_skip_rename_and_overwrite_snapshots() {
        let src_dir = tempdir().expect("src");
        seed_starter_vault(src_dir.path()).expect("seed");
        let src_conn = open_shadow_cache(&src_dir.path().join(".inkant/cache.db")).unwrap();
        src_conn
            .execute(
                "INSERT INTO assets (id, title, alias, kind, tags, path, content_hash)
                 VALUES ('code-review', 'CR', 'cr', 'prompt', 'Rust', 'code-review.md', 'h')",
                [],
            )
            .unwrap();
        record_asset_usage_with_chars(&src_conn, "code-review", 900).unwrap();

        let backup = export_vault_backup(src_dir.path(), Some(&src_conn)).expect("export ok");
        assert_eq!(backup.schema_version, BACKUP_SCHEMA_VERSION);
        assert_eq!(backup.assets.len(), 12);
        assert_eq!(
            backup
                .usage_stats
                .as_ref()
                .and_then(|m| m.get("code-review"))
                .map(|u| (u.use_count, u.chars_saved)),
            Some((1, 900))
        );
        let json = serde_json::to_string_pretty(&backup).expect("serialize");

        // 1. Fresh restore into empty vault
        let dst_dir = tempdir().expect("dst");
        let dst_conn = open_shadow_cache(&dst_dir.path().join(".inkant/cache.db")).unwrap();
        let r1 = restore_vault_backup(&json, dst_dir.path(), Some(&dst_conn), ConflictPolicy::Skip)
            .expect("fresh restore");
        assert_eq!(r1.imported, 12);
        assert_eq!(r1.created, 12);
        assert_eq!(r1.skipped, 0);
        assert_eq!(load_vault(dst_dir.path()).unwrap().len(), 12);

        // Verify restored usage stats persisted in dst_conn
        let restored_chars: i64 = dst_conn
            .query_row(
                "SELECT chars_saved FROM assets WHERE id = 'code-review'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(restored_chars, 900);

        // 2. Skip policy skips all 12 existing assets
        let r_skip =
            restore_vault_backup(&json, dst_dir.path(), Some(&dst_conn), ConflictPolicy::Skip)
                .expect("skip restore");
        assert_eq!(r_skip.skipped, 12);
        assert_eq!(r_skip.imported, 0);

        // 3. Overwrite policy records Time-Machine snapshots BEFORE replacing
        let cr_path = dst_dir.path().join("code-review.md");
        write_atomic(
            &cr_path,
            "---\nid: code-review\ntitle: Local Edited CR\nalias: cr\nkind: prompt\n---\n\nLOCAL_EDITED_BODY\n",
        )
        .unwrap();
        let r_overwrite = restore_vault_backup(
            &json,
            dst_dir.path(),
            Some(&dst_conn),
            ConflictPolicy::Overwrite,
        )
        .expect("overwrite restore");
        assert_eq!(r_overwrite.overwritten, 12);
        assert_eq!(r_overwrite.snapshotted, 12);
        let snaps = list_snapshots(&dst_conn, "code-review").unwrap();
        assert!(
            snaps.iter().any(|s| s.body.contains("LOCAL_EDITED_BODY")),
            "expected pre-overwrite snapshot to preserve local body"
        );

        // 4. Rename policy imports all 12 under non-colliding `-restored` IDs
        let r_rename = restore_vault_backup(
            &json,
            dst_dir.path(),
            Some(&dst_conn),
            ConflictPolicy::Rename,
        )
        .expect("rename restore");
        assert_eq!(r_rename.renamed, 12);
        assert_eq!(load_vault(dst_dir.path()).unwrap().len(), 24);
    }

    #[test]
    fn rejects_traversal_hidden_dirs_reserved_names_and_keeps_disk_untouched_on_batch_error() {
        let dst = tempdir().expect("dst");

        let bad_cases = [
            ("../escape.md", "escape"),
            (".inkant/evil.md", "evil"),
            (".git/hooks.md", "hooks"),
            ("sub/CON.md", "valid-id"),
            ("C:\\Windows\\evil.md", "win"),
            ("not-markdown.txt", "txt"),
        ];

        for (bad_path, id) in bad_cases {
            let payload = serde_json::json!({
                "schema_version": 1,
                "exported_at": 1_700_000_000u64,
                "inkant_version": "0.1.0",
                "assets": [
                    {
                        "id": "good-first",
                        "rel_path": "good-first.md",
                        "markdown": "---\nid: good-first\ntitle: Good\n---\nbody\n",
                        "content_hash": "abc"
                    },
                    {
                        "id": id,
                        "rel_path": bad_path,
                        "markdown": format!("---\nid: {id}\ntitle: Bad\n---\nbody\n"),
                        "content_hash": "def"
                    }
                ]
            });
            let json_str = serde_json::to_string(&payload).unwrap();
            let err = restore_vault_backup(&json_str, dst.path(), None, ConflictPolicy::Skip);
            assert!(err.is_err(), "expected `{bad_path}` to be rejected");
            // Atomicity: `good-first.md` MUST NOT have been written when the 2nd item failed pre-validation!
            assert!(
                !dst.path().join("good-first.md").exists(),
                "pre-validation must prevent partial disk writes for `{bad_path}`"
            );
        }

        // Reject > 2,000 assets
        let too_many: Vec<BackupAssetEntry> = (0..=MAX_BACKUP_ASSETS)
            .map(|i| BackupAssetEntry {
                id: format!("a-{i}"),
                rel_path: format!("a-{i}.md"),
                markdown: format!("---\nid: a-{i}\ntitle: A {i}\n---\nbody"),
                content_hash: "h".into(),
            })
            .collect();
        let big_backup = InkantVaultBackup {
            schema_version: 1,
            exported_at: 1,
            inkant_version: "0.1.0".into(),
            assets: too_many,
            usage_stats: None,
        };
        let big_json = serde_json::to_string(&big_backup).unwrap();
        assert!(restore_vault_backup(&big_json, dst.path(), None, ConflictPolicy::Skip).is_err());

        // Reject oversized JSON (> 32 MiB)
        let huge = " ".repeat(MAX_BACKUP_JSON_BYTES + 1);
        assert!(restore_vault_backup(&huge, dst.path(), None, ConflictPolicy::Skip).is_err());
    }
}
