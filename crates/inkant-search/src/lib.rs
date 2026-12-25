//! High-speed bilingual search engine combining Chinese pinyin initial matching
//! (`ib-pinyin`), fuzzy scoring (`nucleo-matcher`), and UTF-8 -> UTF-16 highlight
//! offset alignment safe for Chinese characters and Emoji.

use ib_pinyin::matcher::PinyinMatcher;
use inkant_core::PromptDoc;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};

/// Highlight range in UTF-16 code units (directly usable by JavaScript / React UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Utf16Span {
    pub start: usize,
    pub end: usize,
}

/// Ranked search result returned to Spotlight / CLI / MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub score: u32,
    pub title_highlights: Vec<Utf16Span>,
}

/// Converts a UTF-8 byte range `[byte_start, byte_end)` inside `text` into
/// UTF-16 code-unit offsets so JS `String.prototype.slice` never drifts on CJK/Emoji.
pub fn utf8_byte_range_to_utf16(
    text: &str,
    byte_start: usize,
    byte_end: usize,
) -> Option<Utf16Span> {
    if byte_start > byte_end || byte_end > text.len() {
        return None;
    }
    if !text.is_char_boundary(byte_start) || !text.is_char_boundary(byte_end) {
        return None;
    }
    let start = text[..byte_start].encode_utf16().count();
    let len = text[byte_start..byte_end].encode_utf16().count();
    Some(Utf16Span {
        start,
        end: start + len,
    })
}

/// Converts a Unicode scalar-value (`char`) index range into UTF-16 offsets.
pub fn char_index_to_utf16_span(text: &str, char_index: usize) -> Option<Utf16Span> {
    let (byte_start, ch) = text.char_indices().nth(char_index)?;
    let byte_end = byte_start + ch.len_utf8();
    utf8_byte_range_to_utf16(text, byte_start, byte_end)
}

/// Fast in-memory hot-path search across alias, pinyin initials, and fuzzy title match.
pub fn search_hot_path(docs: &[PromptDoc], query: &str, limit: usize) -> Vec<SearchHit> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return docs
            .iter()
            .take(limit)
            .map(|d| SearchHit {
                id: d.frontmatter.id.clone(),
                title: d.frontmatter.title.clone(),
                alias: d.frontmatter.alias.clone(),
                score: 1,
                title_highlights: Vec::new(),
            })
            .collect();
    }

    let query_lower = trimmed.to_lowercase();
    let pinyin_matcher = PinyinMatcher::builder(query_lower.as_str()).build();
    let mut nucleo = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut hits = Vec::new();

    for doc in docs {
        let mut best_score: u32 = 0;
        let mut highlights = Vec::new();

        // 1. Exact 2-letter alias match gets top priority (Spotlight instant trigger).
        if let Some(alias) = &doc.frontmatter.alias {
            if alias.eq_ignore_ascii_case(trimmed) {
                best_score = best_score.max(10_000);
            } else if alias.to_lowercase().starts_with(&query_lower) {
                best_score = best_score.max(6_000);
            }
        }

        // 2. Chinese pinyin / initial match (e.g. "dmsc" -> "深度代码审查").
        if let Some(m) = pinyin_matcher.find(&doc.frontmatter.title) {
            best_score = best_score.max(5_000);
            if let Some(span) = utf8_byte_range_to_utf16(&doc.frontmatter.title, m.start(), m.end())
            {
                highlights.push(span);
            }
        }

        // 3. Nucleo fuzzy match on title + tags.
        buf.clear();
        let haystack = Utf32Str::new(&doc.frontmatter.title, &mut buf);
        let mut indices = Vec::new();
        if let Some(score) = pattern.indices(haystack, &mut nucleo, &mut indices) {
            if score > best_score {
                best_score = score;
                highlights = indices
                    .into_iter()
                    .filter_map(|idx| {
                        char_index_to_utf16_span(&doc.frontmatter.title, idx as usize)
                    })
                    .collect();
            } else if best_score == 0 {
                best_score = score;
            }
        }

        if best_score > 0 {
            hits.push(SearchHit {
                id: doc.frontmatter.id.clone(),
                title: doc.frontmatter.title.clone(),
                alias: doc.frontmatter.alias.clone(),
                score: best_score,
                title_highlights: highlights,
            });
        }
    }

    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    hits.truncate(limit);
    hits
}

/// Tokenizes Chinese + English text via `jieba-rs` for SQLite FTS5 indexing.
pub fn tokenize_for_fts5(text: &str) -> String {
    use std::sync::LazyLock;
    static JIEBA: LazyLock<jieba_rs::Jieba> = LazyLock::new(jieba_rs::Jieba::new);
    JIEBA
        .cut_for_search(text, true)
        .into_iter()
        .map(|t| t.word)
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkant_core::{AssetFrontmatter, AssetKind};
    use std::path::PathBuf;

    fn sample_doc(id: &str, title: &str, alias: Option<&str>) -> PromptDoc {
        PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.to_string(),
                title: title.to_string(),
                alias: alias.map(str::to_string),
                kind: AssetKind::Prompt,
                tags: vec![],
                description: None,
                variables: vec![],
            },
            body: String::new(),
            path: PathBuf::from(format!("{id}.md")),
            content_hash: String::new(),
        }
    }

    #[test]
    fn utf16_highlight_aligns_across_emoji_and_cjk() {
        let title = "🚀代码审查 Review";
        // "🚀" is 4 bytes UTF-8 and 2 code units UTF-16.
        let byte_start = title.find("代码").expect("find cjk");
        let byte_end = byte_start + "代码".len();
        let span = utf8_byte_range_to_utf16(title, byte_start, byte_end).expect("span");
        assert_eq!(span, Utf16Span { start: 2, end: 4 });

        let utf16: Vec<u16> = title.encode_utf16().collect();
        let sliced = String::from_utf16(&utf16[span.start..span.end]).expect("valid utf16");
        assert_eq!(sliced, "代码");
    }

    #[test]
    fn pinyin_initial_and_alias_search_work() {
        let docs = vec![
            sample_doc("code-review", "深度代码审查", Some("cr")),
            sample_doc("business-polish", "地道职场沟通润色", Some("rs")),
        ];

        let by_alias = search_hot_path(&docs, "cr", 10);
        assert_eq!(by_alias[0].id, "code-review");

        let by_pinyin = search_hot_path(&docs, "dmsc", 10);
        assert_eq!(by_pinyin[0].id, "code-review");
        assert!(!by_pinyin[0].title_highlights.is_empty());

        let tokens = tokenize_for_fts5("深度代码审查 Rust");
        assert!(tokens.contains("代码") && tokens.contains("审查"));
    }
}
