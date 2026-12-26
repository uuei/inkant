//! Local-first zero-telemetry vault usage statistics & 14-day activity aggregation.

use std::collections::HashMap;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::{
    AssetKind, CoreError, ImmediateTxGuard, PromptDoc, civil_from_days, unix_timestamp_secs,
};

/// Assumed average human typing speed (characters per minute) used to estimate saved typing time.
const ESTIMATED_CHARS_PER_MINUTE: f64 = 250.0;

/// Per-asset usage summary returned in [`VaultStats::top_assets`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopAssetStat {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub kind: AssetKind,
    pub use_count: u64,
    pub chars_saved: u64,
    pub last_used_at: i64,
    pub pinned: bool,
}

/// Tag frequency count returned in [`VaultStats::top_tags`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagCount {
    pub tag: String,
    pub count: usize,
}

/// Single UTC day usage bucket returned in [`VaultStats::daily_series_14d`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DailyUsagePoint {
    pub day: String,
    pub uses: u64,
    pub chars_saved: u64,
}

/// Complete local-only usage & inventory report for an Inkant vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultStats {
    pub total_assets: usize,
    pub prompt_count: usize,
    pub persona_count: usize,
    pub skill_count: usize,
    pub rule_count: usize,
    pub pinned_count: usize,
    pub total_uses: u64,
    pub total_chars_saved: u64,
    pub estimated_minutes_saved: f64,
    pub top_assets: Vec<TopAssetStat>,
    pub top_tags: Vec<TagCount>,
    pub daily_series_14d: Vec<DailyUsagePoint>,
}

/// Aggregates inventory counts, usage counters, top assets/tags, and a continuous
/// 14-day UTC daily series from SQLite shadow cache and loaded vault documents.
pub fn query_vault_stats(
    conn: &Connection,
    docs: &[PromptDoc],
    top_n: usize,
) -> Result<VaultStats, CoreError> {
    let mut prompt_count = 0usize;
    let mut persona_count = 0usize;
    let mut skill_count = 0usize;
    let mut rule_count = 0usize;
    let mut pinned_count = 0usize;
    let mut tag_counts: HashMap<String, usize> = HashMap::new();

    for doc in docs {
        match doc.frontmatter.kind {
            AssetKind::Prompt => prompt_count += 1,
            AssetKind::Persona => persona_count += 1,
            AssetKind::Skill => skill_count += 1,
            AssetKind::Rule => rule_count += 1,
        }
        if doc.frontmatter.pinned {
            pinned_count += 1;
        }
        for raw_tag in &doc.frontmatter.tags {
            let trimmed = raw_tag.trim();
            if !trimmed.is_empty() {
                *tag_counts.entry(trimmed.to_string()).or_insert(0) += 1;
            }
        }
    }

    // Load per-asset usage counters from SQLite.
    let mut usage_map: HashMap<String, (u64, u64, i64)> = HashMap::new();
    {
        let mut stmt =
            conn.prepare("SELECT id, use_count, chars_saved, last_used_at FROM assets")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?.max(0) as u64,
                row.get::<_, i64>(2)?.max(0) as u64,
                row.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (id, uses, chars, last_used) = row?;
            usage_map.insert(id, (uses, chars, last_used));
        }
    }

    let mut total_uses: u64 = 0;
    let mut total_chars_saved: u64 = 0;
    let mut top_assets: Vec<TopAssetStat> = Vec::new();

    for doc in docs {
        let (use_count, chars_saved, last_used_at) = usage_map
            .get(&doc.frontmatter.id)
            .copied()
            .unwrap_or((0, 0, 0));
        total_uses = total_uses.saturating_add(use_count);
        total_chars_saved = total_chars_saved.saturating_add(chars_saved);
        if use_count > 0 {
            top_assets.push(TopAssetStat {
                id: doc.frontmatter.id.clone(),
                title: doc.frontmatter.title.clone(),
                alias: doc.frontmatter.alias.clone(),
                kind: doc.frontmatter.kind,
                use_count,
                chars_saved,
                last_used_at,
                pinned: doc.frontmatter.pinned,
            });
        }
    }

    top_assets.sort_by(|a, b| {
        b.use_count
            .cmp(&a.use_count)
            .then_with(|| b.chars_saved.cmp(&a.chars_saved))
            .then_with(|| b.last_used_at.cmp(&a.last_used_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    top_assets.truncate(top_n);

    let mut top_tags: Vec<TagCount> = tag_counts
        .into_iter()
        .map(|(tag, count)| TagCount { tag, count })
        .collect();
    top_tags.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.tag.cmp(&b.tag)));
    top_tags.truncate(top_n.max(12));

    // Load daily usage buckets and materialize a continuous 14-day UTC series.
    let mut daily_map: HashMap<String, (u64, u64)> = HashMap::new();
    {
        let mut stmt = conn.prepare("SELECT day, uses, chars_saved FROM usage_daily")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?.max(0) as u64,
                row.get::<_, i64>(2)?.max(0) as u64,
            ))
        })?;
        for row in rows {
            let (day, uses, chars) = row?;
            daily_map.insert(day, (uses, chars));
        }
    }

    let today_days = unix_timestamp_secs().div_euclid(86_400);
    let mut daily_series_14d = Vec::with_capacity(14);
    for offset in (0..14i64).rev() {
        let (y, m, d) = civil_from_days(today_days - offset);
        let day = format!("{y:04}-{m:02}-{d:02}");
        let (uses, chars_saved) = daily_map.get(&day).copied().unwrap_or((0, 0));
        daily_series_14d.push(DailyUsagePoint {
            day,
            uses,
            chars_saved,
        });
    }

    let estimated_minutes_saved =
        ((total_chars_saved as f64 / ESTIMATED_CHARS_PER_MINUTE) * 10.0).round() / 10.0;

    Ok(VaultStats {
        total_assets: docs.len(),
        prompt_count,
        persona_count,
        skill_count,
        rule_count,
        pinned_count,
        total_uses,
        total_chars_saved,
        estimated_minutes_saved,
        top_assets,
        top_tags,
        daily_series_14d,
    })
}

/// Resets all local usage counters (`use_count`, `last_used_at`, `chars_saved`) and
/// clears the `usage_daily` table inside an atomic `BEGIN IMMEDIATE` transaction.
pub fn reset_usage_stats(conn: &Connection) -> Result<(), CoreError> {
    let tx = ImmediateTxGuard::begin(conn)?;
    conn.execute(
        "UPDATE assets SET use_count = 0, last_used_at = 0, chars_saved = 0",
        [],
    )?;
    conn.execute("DELETE FROM usage_daily", [])?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AssetFrontmatter, open_shadow_cache, record_asset_usage, record_asset_usage_with_chars,
    };
    use rusqlite::params;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn make_doc(id: &str, kind: AssetKind, pinned: bool, tags: &[&str]) -> PromptDoc {
        PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.to_string(),
                title: format!("Title {id}"),
                alias: Some(id.to_string()),
                kind,
                tags: tags.iter().map(|s| (*s).to_string()).collect(),
                description: None,
                variables: Vec::new(),
                pinned,
            },
            body: format!("Body of {id}"),
            path: PathBuf::from(format!("{id}.md")),
            content_hash: blake3::hash(id.as_bytes()).to_hex().to_string(),
        }
    }

    #[test]
    fn queries_and_resets_vault_stats_accurately() {
        let dir = tempdir().expect("tempdir");
        let conn = open_shadow_cache(&dir.path().join("cache.db")).expect("open cache");

        let docs = vec![
            make_doc("cr", AssetKind::Prompt, true, &["Rust", "编程"]),
            make_doc("arch", AssetKind::Persona, false, &["Rust", "架构"]),
            make_doc("auditor", AssetKind::Skill, true, &["Rust"]),
            make_doc("no-slop", AssetKind::Rule, false, &["写作"]),
        ];

        for d in &docs {
            conn.execute(
                "INSERT INTO assets (id, title, alias, kind, tags, path, content_hash, pinned)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    d.frontmatter.id,
                    d.frontmatter.title,
                    d.frontmatter.alias,
                    d.frontmatter.kind.as_str(),
                    d.frontmatter.tags.join(","),
                    d.path.to_string_lossy().as_ref(),
                    d.content_hash,
                    if d.frontmatter.pinned { 1 } else { 0 },
                ],
            )
            .unwrap();
        }

        record_asset_usage_with_chars(&conn, "cr", 500).unwrap();
        record_asset_usage_with_chars(&conn, "cr", 750).unwrap();
        record_asset_usage(&conn, "auditor").unwrap();

        let stats = query_vault_stats(&conn, &docs, 10).expect("query stats");
        assert_eq!(stats.total_assets, 4);
        assert_eq!(stats.prompt_count, 1);
        assert_eq!(stats.persona_count, 1);
        assert_eq!(stats.skill_count, 1);
        assert_eq!(stats.rule_count, 1);
        assert_eq!(stats.pinned_count, 2);
        assert_eq!(stats.total_uses, 3);
        assert_eq!(stats.total_chars_saved, 1250);
        assert!((stats.estimated_minutes_saved - 5.0).abs() < 1e-6);

        assert_eq!(stats.top_assets.len(), 2);
        assert_eq!(stats.top_assets[0].id, "cr");
        assert_eq!(stats.top_assets[0].use_count, 2);
        assert_eq!(stats.top_assets[0].chars_saved, 1250);
        assert!(stats.top_assets[0].pinned);
        assert_eq!(stats.top_assets[1].id, "auditor");

        assert_eq!(stats.top_tags[0].tag, "Rust");
        assert_eq!(stats.top_tags[0].count, 3);

        assert_eq!(stats.daily_series_14d.len(), 14);
        let today = stats.daily_series_14d.last().unwrap();
        assert_eq!(today.uses, 3);
        assert_eq!(today.chars_saved, 1250);

        // Reset clears all usage counters and daily series
        reset_usage_stats(&conn).expect("reset ok");
        let after = query_vault_stats(&conn, &docs, 10).expect("query after reset");
        assert_eq!(after.total_uses, 0);
        assert_eq!(after.total_chars_saved, 0);
        assert_eq!(after.estimated_minutes_saved, 0.0);
        assert!(after.top_assets.is_empty());
        assert!(after.daily_series_14d.iter().all(|p| p.uses == 0));
    }
}
