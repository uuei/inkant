//! Importers & one-way Skill / IDE Rule exporters:
//! - Import from Raycast Snippets JSON, Cherry Studio JSON, Obsidian folder, CSV
//! - Export Skills (`SKILL.md`) & IDE Rules (`AGENTS.md` / `CLAUDE.md` / `.cursorrules`)

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{AssetFrontmatter, AssetKind, CoreError, PromptDoc, write_atomic};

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

fn slugify(input: &str, fallback_idx: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("imported-{fallback_idx}")
    } else {
        trimmed
    }
}

/// Imports a Raycast Snippets JSON array (`[{ name, text, keyword }]`) into `vault_root`.
pub fn import_raycast_json(json_str: &str, vault_root: &Path) -> Result<Vec<PathBuf>, CoreError> {
    let items: Vec<RaycastSnippet> = serde_yaml_ng::from_str(json_str)?;
    let mut created = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let id = slugify(&item.name, idx + 1);
        let alias = item
            .keyword
            .map(|k| k.trim_start_matches(['!', ';', '/', ':']).to_string())
            .filter(|k| !k.is_empty());
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.clone(),
                title: item.name,
                alias,
                kind: AssetKind::Prompt,
                tags: vec!["imported".into(), "raycast".into()],
                description: None,
                variables: vec![],
            },
            body: item.text,
            path: PathBuf::from(format!("imported/raycast-{id}.md")),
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
    let items: Vec<CherryAssistant> = serde_yaml_ng::from_str(json_str)?;
    let mut created = Vec::new();
    for (idx, item) in items.into_iter().enumerate() {
        let id = slugify(&item.name, idx + 1);
        let mut tags = item.group;
        tags.push("cherry-studio".into());
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.clone(),
                title: item.name,
                alias: None,
                kind: AssetKind::Persona,
                tags,
                description: None,
                variables: vec![],
            },
            body: item.prompt,
            path: PathBuf::from(format!("imported/cherry-{id}.md")),
            content_hash: String::new(),
        };
        let dest = vault_root.join(&doc.path);
        write_atomic(&dest, &doc.to_markdown()?)?;
        created.push(dest);
    }
    Ok(created)
}

/// Imports simple CSV rows (`title,alias,tags,body`, header optional) into `vault_root`.
pub fn import_csv(csv_str: &str, vault_root: &Path) -> Result<Vec<PathBuf>, CoreError> {
    let mut created = Vec::new();
    for (idx, line) in csv_str.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || (idx == 0 && trimmed.to_ascii_lowercase().starts_with("title,")) {
            continue;
        }
        let parts = parse_csv_row(trimmed);
        if parts.len() < 4 {
            continue;
        }
        let title = parts[0].trim().to_string();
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
        let body = parts[3].replace("\\n", "\n");
        let id = slugify(&title, idx + 1);
        let doc = PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.clone(),
                title,
                alias,
                kind: AssetKind::Prompt,
                tags,
                description: None,
                variables: vec![],
            },
            body,
            path: PathBuf::from(format!("imported/csv-{id}.md")),
            content_hash: String::new(),
        };
        let dest = vault_root.join(&doc.path);
        write_atomic(&dest, &doc.to_markdown()?)?;
        created.push(dest);
    }
    Ok(created)
}

fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                fields.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    fields.push(cur);
    fields
}

/// Imports plain Markdown files from an Obsidian folder into `vault_root/imported/obsidian/`.
pub fn import_obsidian_folder(
    source_dir: &Path,
    vault_root: &Path,
) -> Result<Vec<PathBuf>, CoreError> {
    let mut created = Vec::new();
    if !source_dir.exists() {
        return Ok(created);
    }
    for entry in fs::read_dir(source_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("md") {
            let raw = fs::read_to_string(&path)?;
            let mut doc = PromptDoc::parse_markdown(&path, &raw)?;
            if !doc.frontmatter.tags.iter().any(|t| t == "obsidian") {
                doc.frontmatter.tags.push("obsidian".into());
            }
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("note.md");
            let dest = vault_root.join("imported/obsidian").join(file_name);
            write_atomic(&dest, &doc.to_markdown()?)?;
            created.push(dest);
        }
    }
    Ok(created)
}

/// One-way exports an Agent Skill (`SKILL.md`) into a target skills root directory
/// (e.g., `~/.claude/skills/<id>/SKILL.md` or `<repo>/.agents/skills/<id>/SKILL.md`).
pub fn export_skill_one_way(
    doc: &PromptDoc,
    target_skills_root: &Path,
) -> Result<PathBuf, CoreError> {
    let dest = target_skills_root
        .join(&doc.frontmatter.id)
        .join("SKILL.md");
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
    fn imports_raycast_cherry_and_csv() {
        let dir = tempdir().expect("tempdir");
        let r = import_raycast_json(
            r#"[{"name":"Code Fix","text":"Fix {{code}}","keyword":";fx"}]"#,
            dir.path(),
        )
        .expect("raycast");
        assert_eq!(r.len(), 1);

        let c = import_cherry_studio_json(
            r#"[{"name":"Rust Expert","prompt":"You are a Rust expert.","group":["dev"]}]"#,
            dir.path(),
        )
        .expect("cherry");
        assert_eq!(c.len(), 1);

        let csv = import_csv(
            "title,alias,tags,body\n周报润色,zb,职场;写作,\"帮我润色：{{text}}\"\n",
            dir.path(),
        )
        .expect("csv");
        assert_eq!(csv.len(), 1);
    }
}
