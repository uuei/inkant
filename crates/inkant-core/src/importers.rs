//! Importers & one-way Skill / IDE Rule exporters:
//! - Import from Raycast Snippets JSON (`serde_json`), Cherry Studio JSON (`serde_json`),
//!   Obsidian folder (recursive, symlink-safe), RFC 4180 multi-line CSV
//! - Export Skills (`SKILL.md`, path-traversal protected) & IDE Rules (`AGENTS.md` / `CLAUDE.md` / `.cursorrules`)

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{
    AssetFrontmatter, AssetKind, CoreError, PromptDoc, is_windows_reserved_name, load_vault,
    validate_asset_id, write_atomic,
};

const MAX_IMPORT_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_OBSIDIAN_DEPTH: usize = 16;
const MAX_OBSIDIAN_FILES: usize = 500;
const MAX_OBSIDIAN_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Deserialize)]
struct RaycastSnippet {
    name: String,
    text: String,
    #[serde(default)]
    keyword: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CherryAssistant {
    #[serde(alias = "title")]
    name: String,
    #[serde(alias = "content")]
    prompt: String,
    #[serde(default)]
    group: Vec<String>,
}

fn check_import_size(input: &str) -> Result<(), CoreError> {
    if input.len() > MAX_IMPORT_INPUT_BYTES {
        return Err(CoreError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("import payload exceeds {MAX_IMPORT_INPUT_BYTES} byte limit"),
        )));
    }
    Ok(())
}

fn existing_vault_ids(vault_root: &Path) -> HashSet<String> {
    load_vault(vault_root)
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.frontmatter.id.to_ascii_lowercase())
        .collect()
}

fn unique_slug(
    source_prefix: &str,
    title: &str,
    body: &str,
    fallback_idx: usize,
    used_ids: &mut HashSet<String>,
) -> String {
    let mut out = String::with_capacity(48);
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    let digest = blake3::hash(format!("{source_prefix}\0{title}\0{body}").as_bytes()).to_hex();
    let hash4 = &digest[..4];

    let base = if trimmed.is_empty() || is_windows_reserved_name(trimmed) {
        format!("{source_prefix}-{fallback_idx}-{hash4}")
    } else {
        trimmed.to_string()
    };

    if used_ids.insert(base.to_ascii_lowercase()) {
        return base;
    }

    let with_hash = format!("{}-{hash4}", &base[..base.len().min(55)]);
    if used_ids.insert(with_hash.to_ascii_lowercase()) {
        return with_hash;
    }

    for n in 2usize.. {
        let suffix = format!("-{n}");
        let max_prefix = 64 - suffix.len();
        let candidate = format!("{}{suffix}", &with_hash[..with_hash.len().min(max_prefix)]);
        if used_ids.insert(candidate.to_ascii_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

fn imported_rel_path(prefix: &str, id: &str) -> PathBuf {
    if id.starts_with(&format!("{prefix}-")) {
        PathBuf::from(format!("imported/{id}.md"))
    } else {
        PathBuf::from(format!("imported/{prefix}-{id}.md"))
    }
}

/// Imports a Raycast Snippets JSON array (`[{ name, text, keyword }]`) into `vault_root`.
pub fn import_raycast_json(json_str: &str, vault_root: &Path) -> Result<Vec<PathBuf>, CoreError> {
    check_import_size(json_str)?;
    let cleaned = json_str.strip_prefix('\u{FEFF}').unwrap_or(json_str);
    let items: Vec<RaycastSnippet> = serde_json::from_str(cleaned)?;
    let mut used_ids = existing_vault_ids(vault_root);
    let mut created = Vec::with_capacity(items.len());

    for (idx, item) in items.into_iter().enumerate() {
        let id = unique_slug("raycast", &item.name, &item.text, idx + 1, &mut used_ids);
        let alias = item
            .keyword
            .map(|k| k.trim_start_matches(['!', ';', '/', ':']).to_string())
            .filter(|k| !k.is_empty());
        let rel_path = imported_rel_path("raycast", &id);
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id,
                title: item.name,
                alias,
                kind: AssetKind::Prompt,
                tags: vec!["imported".into(), "raycast".into()],
                description: None,
                variables: vec![],
                pinned: false,
            },
            body: item.text,
            path: rel_path,
            content_hash: String::new(),
        };
        let dest = vault_root.join(&doc.path);
        write_atomic(&dest, &doc.to_markdown()?)?;
        created.push(dest);
    }
    Ok(created)
}

/// Imports a Cherry Studio assistants JSON array into `vault_root`.
pub fn import_cherry_studio_json(
    json_str: &str,
    vault_root: &Path,
) -> Result<Vec<PathBuf>, CoreError> {
    check_import_size(json_str)?;
    let cleaned = json_str.strip_prefix('\u{FEFF}').unwrap_or(json_str);
    let items: Vec<CherryAssistant> = serde_json::from_str(cleaned)?;
    let mut used_ids = existing_vault_ids(vault_root);
    let mut created = Vec::with_capacity(items.len());

    for (idx, item) in items.into_iter().enumerate() {
        let id = unique_slug("cherry", &item.name, &item.prompt, idx + 1, &mut used_ids);
        let mut tags = item.group;
        if !tags.iter().any(|t| t == "cherry-studio") {
            tags.push("cherry-studio".into());
        }
        let rel_path = imported_rel_path("cherry", &id);
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id,
                title: item.name,
                alias: None,
                kind: AssetKind::Persona,
                tags,
                description: None,
                variables: vec![],
                pinned: false,
            },
            body: item.prompt,
            path: rel_path,
            content_hash: String::new(),
        };
        let dest = vault_root.join(&doc.path);
        write_atomic(&dest, &doc.to_markdown()?)?;
        created.push(dest);
    }
    Ok(created)
}

/// Imports RFC 4180 CSV rows (`title,alias,tags,body`, header optional) into `vault_root`.
/// Properly handles multi-line quoted cells, escaped `""`, unquoted commas in body, and preserves literal `\n` in code.
pub fn import_csv(csv_str: &str, vault_root: &Path) -> Result<Vec<PathBuf>, CoreError> {
    check_import_size(csv_str)?;
    let cleaned = csv_str.strip_prefix('\u{FEFF}').unwrap_or(csv_str);
    let records = parse_csv_records(cleaned);
    let mut used_ids = existing_vault_ids(vault_root);
    let mut created = Vec::new();

    for (idx, parts) in records.into_iter().enumerate() {
        if parts.is_empty() || (parts.len() == 1 && parts[0].trim().is_empty()) {
            continue;
        }
        if idx == 0 && parts[0].trim().eq_ignore_ascii_case("title") {
            continue;
        }
        if parts.len() < 4 {
            continue;
        }
        let title = parts[0].trim().to_string();
        if title.is_empty() {
            continue;
        }
        let alias = {
            let a = parts[1].trim();
            if a.is_empty() {
                None
            } else {
                Some(a.to_string())
            }
        };
        let tags: Vec<String> = parts[2]
            .split([';', '|'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let body = parts[3..].join(",");
        let id = unique_slug("csv", &title, &body, idx + 1, &mut used_ids);
        let rel_path = imported_rel_path("csv", &id);
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id,
                title,
                alias,
                kind: AssetKind::Prompt,
                tags,
                description: None,
                variables: vec![],
                pinned: false,
            },
            body,
            path: rel_path,
            content_hash: String::new(),
        };
        let dest = vault_root.join(&doc.path);
        write_atomic(&dest, &doc.to_markdown()?)?;
        created.push(dest);
    }
    Ok(created)
}

/// Full RFC 4180 CSV state machine supporting multi-line quoted fields, CRLF/LF, and `""` escapes.
fn parse_csv_records(input: &str) -> Vec<Vec<String>> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            match ch {
                '"' => {
                    if chars.peek() == Some(&'"') {
                        current_field.push('"');
                        chars.next();
                    } else {
                        in_quotes = false;
                    }
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_field.push('\n');
                }
                _ => current_field.push(ch),
            }
        } else {
            match ch {
                '"' if at_field_start && current_field.trim().is_empty() => {
                    current_field.clear();
                    in_quotes = true;
                    at_field_start = false;
                }
                ',' => {
                    current_row.push(std::mem::take(&mut current_field));
                    at_field_start = true;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut current_field));
                    records.push(std::mem::take(&mut current_row));
                    at_field_start = true;
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut current_field));
                    records.push(std::mem::take(&mut current_row));
                    at_field_start = true;
                }
                _ => {
                    current_field.push(ch);
                    at_field_start = false;
                }
            }
        }
    }

    if !current_row.is_empty() || !current_field.is_empty() {
        current_row.push(current_field);
        records.push(current_row);
    }

    records
}

/// Imports plain Markdown files recursively from an Obsidian folder into
/// `vault_root/imported/obsidian/`, skipping symlinks, hidden directories,
/// and unreadable/non-UTF-8 files while deduplicating asset IDs.
pub fn import_obsidian_folder(
    source_dir: &Path,
    vault_root: &Path,
) -> Result<Vec<PathBuf>, CoreError> {
    let mut created = Vec::new();
    if !source_dir.exists() {
        return Ok(created);
    }
    let mut used_ids = existing_vault_ids(vault_root);
    let mut counter = 0usize;
    import_obsidian_recursive(
        source_dir,
        vault_root,
        0,
        &mut used_ids,
        &mut counter,
        &mut created,
    )?;
    Ok(created)
}

fn import_obsidian_recursive(
    dir: &Path,
    vault_root: &Path,
    depth: usize,
    used_ids: &mut HashSet<String>,
    counter: &mut usize,
    created: &mut Vec<PathBuf>,
) -> Result<(), CoreError> {
    if depth > MAX_OBSIDIAN_DEPTH || created.len() >= MAX_OBSIDIAN_FILES {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry_res in entries {
        if created.len() >= MAX_OBSIDIAN_FILES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        if ft.is_dir() {
            if depth < MAX_OBSIDIAN_DEPTH {
                import_obsidian_recursive(
                    &path,
                    vault_root,
                    depth + 1,
                    used_ids,
                    counter,
                    created,
                )?;
            }
        } else if ft.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() > MAX_OBSIDIAN_FILE_BYTES {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(mut doc) = PromptDoc::parse_markdown(&path, &raw) else {
                continue;
            };
            *counter += 1;
            let unique_id = if used_ids.insert(doc.frontmatter.id.to_ascii_lowercase()) {
                doc.frontmatter.id.clone()
            } else {
                unique_slug(
                    "obsidian",
                    &doc.frontmatter.title,
                    &doc.body,
                    *counter,
                    used_ids,
                )
            };
            doc.frontmatter.id = unique_id.clone();
            if !doc.frontmatter.tags.iter().any(|t| t == "obsidian") {
                doc.frontmatter.tags.push("obsidian".into());
            }
            let dest = vault_root
                .join("imported/obsidian")
                .join(format!("{unique_id}.md"));
            write_atomic(&dest, &doc.to_markdown()?)?;
            created.push(dest);
        }
    }
    Ok(())
}

/// One-way exports an Agent Skill (`SKILL.md`) into a target skills root directory
/// (e.g., `~/.claude/skills/<id>/SKILL.md` or `<repo>/.agents/skills/<id>/SKILL.md`),
/// strictly validating `doc.frontmatter.id` and verifying the destination stays inside `target_skills_root`.
pub fn export_skill_one_way(
    doc: &PromptDoc,
    target_skills_root: &Path,
) -> Result<PathBuf, CoreError> {
    validate_asset_id(&doc.frontmatter.id)?;
    fs::create_dir_all(target_skills_root)?;
    let canon_root = fs::canonicalize(target_skills_root)?;
    let skill_dir = canon_root.join(&doc.frontmatter.id);

    if let Ok(meta) = fs::symlink_metadata(&skill_dir) {
        if meta.file_type().is_symlink() {
            return Err(CoreError::PathTraversal(skill_dir));
        }
        let canon_skill_dir = fs::canonicalize(&skill_dir)?;
        if !canon_skill_dir.starts_with(&canon_root) {
            return Err(CoreError::PathTraversal(canon_skill_dir));
        }
    }
    if !skill_dir.starts_with(&canon_root) {
        return Err(CoreError::PathTraversal(skill_dir));
    }

    let dest = skill_dir.join("SKILL.md");
    if let Ok(meta) = fs::symlink_metadata(&dest)
        && meta.file_type().is_symlink()
    {
        return Err(CoreError::PathTraversal(dest));
    }
    write_atomic(&dest, &doc.to_markdown()?)?;
    Ok(dest)
}

/// One-way exports composed IDE rule documents into `.cursorrules`, `CLAUDE.md`, or `AGENTS.md`.
pub fn export_rules_one_way(docs: &[&PromptDoc], dest_file: &Path) -> Result<PathBuf, CoreError> {
    let mut merged = String::from("<!-- Generated by Inkant (墨咒) — One-way Rule Sync -->\n\n");
    for doc in docs {
        merged.push_str(&format!("<!-- source: {} -->\n", doc.frontmatter.id));
        merged.push_str(doc.body.trim());
        merged.push_str("\n\n");
    }
    write_atomic(dest_file, &merged)?;
    Ok(dest_file.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn imports_raycast_cherry_and_multiline_rfc4180_csv_with_dedup_ids() {
        let dir = tempdir().expect("tempdir");

        // YAML alias bomb must be rejected by strict serde_json parser
        let yaml_bomb = "a: &a [1, 2]\nb: [*a, *a]";
        assert!(import_raycast_json(yaml_bomb, dir.path()).is_err());
        assert!(import_cherry_studio_json(yaml_bomb, dir.path()).is_err());

        // Chinese-only titles across Raycast & Cherry must NOT collide on `imported-1`
        let r = import_raycast_json(
            r#"[{"name":"代码审查","text":"Fix {{code}}","keyword":";fx"}]"#,
            dir.path(),
        )
        .expect("raycast");
        assert_eq!(r.len(), 1);

        let c = import_cherry_studio_json(
            r#"[{"name":"代码审查","prompt":"You are a Rust expert.","group":["dev"]}]"#,
            dir.path(),
        )
        .expect("cherry");
        assert_eq!(c.len(), 1);

        // Multi-line quoted RFC 4180 CSV with embedded newline, comma, escaped quotes, and literal `\n`
        // plus unquoted comma in body column (#41 Med#5)
        let csv_data = "title,alias,tags,body\r\n周报润色,zb,职场;写作,\"第一行，带逗号\r\n第二行 \"\"引号\"\" 与字面 \\n 保留\"\r\nComma Test,cm,dev,first part, second part, third part\r\n";
        let csv = import_csv(csv_data, dir.path()).expect("csv");
        assert_eq!(csv.len(), 2);

        let loaded = load_vault(dir.path()).expect("load imported vault");
        assert_eq!(loaded.len(), 4);
        let csv_doc = loaded
            .iter()
            .find(|d| d.frontmatter.title == "周报润色")
            .unwrap();
        assert!(
            csv_doc
                .body
                .contains("第一行，带逗号\n第二行 \"引号\" 与字面 \\n 保留")
        );
        let comma_doc = loaded
            .iter()
            .find(|d| d.frontmatter.title == "Comma Test")
            .unwrap();
        assert_eq!(comma_doc.body.trim(), "first part, second part, third part");
    }

    #[test]
    fn export_skill_rejects_traversal_and_reserved_ids() {
        let dir = tempdir().expect("tempdir");
        for bad_id in ["../../etc/evil", "/tmp/abs", "CON", "NUL", ""] {
            let doc = PromptDoc {
                frontmatter: AssetFrontmatter {
                    id: bad_id.to_string(),
                    title: "Bad".into(),
                    alias: None,
                    kind: AssetKind::Skill,
                    tags: vec![],
                    description: None,
                    variables: vec![],
                    pinned: false,
                },
                body: "nope".into(),
                path: PathBuf::from("bad.md"),
                content_hash: String::new(),
            };
            assert!(
                export_skill_one_way(&doc, dir.path()).is_err(),
                "expected export_skill_one_way to reject `{bad_id}`"
            );
        }

        let good = PromptDoc {
            frontmatter: AssetFrontmatter {
                id: "rust-auditor".into(),
                title: "Rust Auditor".into(),
                alias: None,
                kind: AssetKind::Skill,
                tags: vec![],
                description: None,
                variables: vec![],
                pinned: false,
            },
            body: "# Skill".into(),
            path: PathBuf::from("rust-auditor.md"),
            content_hash: String::new(),
        };
        let out = export_skill_one_way(&good, dir.path()).expect("valid export ok");
        assert!(out.ends_with("rust-auditor/SKILL.md"));
        assert!(out.exists());
    }

    #[test]
    fn obsidian_import_enforces_file_size_and_count_limits() {
        let src = tempdir().expect("src tempdir");
        let vault = tempdir().expect("vault tempdir");

        // Oversized (>1 MiB) markdown file must be skipped
        let huge = "x".repeat(MAX_OBSIDIAN_FILE_BYTES as usize + 64);
        fs::write(src.path().join("huge.md"), huge).unwrap();

        // Create MAX_OBSIDIAN_FILES + 25 small valid notes
        for i in 0..(MAX_OBSIDIAN_FILES + 25) {
            fs::write(
                src.path().join(format!("note-{i:04}.md")),
                format!("---\nid: obs-{i:04}\ntitle: Note {i}\n---\n\nbody {i}"),
            )
            .unwrap();
        }

        let imported = import_obsidian_folder(src.path(), vault.path()).expect("import ok");
        assert_eq!(imported.len(), MAX_OBSIDIAN_FILES);
        assert!(
            !imported
                .iter()
                .any(|p| p.file_name().and_then(|n| n.to_str()) == Some("huge.md"))
        );
    }
}
