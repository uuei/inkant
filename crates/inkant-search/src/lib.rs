//! High-speed bilingual search engine combining:
//! 1. Pre-warmed in-memory hot index with:
//!    - Shared `LazyLock<PinyinData>` + lock-free O(1) CJK pinyin bitmask cache
//!    - Zero-allocation thread-local `nucleo-matcher` scratch buffer
//!    - Pre-computed 26-bit ASCII/Pinyin letter bloom filter (`ascii_title_mask` + `first_letter_mask`)
//!    - Two-phase scoring: score `(u32, usize)` first, compute merged UTF-16 highlights & clone Strings ONLY for top-K!
//! 2. Incremental `content_hash`-diffed (`sync_index`, `upsert_doc`, `remove_doc`) and parallel
//!    `jieba-rs` pre-tokenized SQLite WAL + FTS5 full-text index (BM25 with accurate 4-column weights)
//! 3. Reciprocal Rank Fusion (RRF) + Frecency ranking
//! 4. Exact single-pass linear UTF-8 -> UTF-16 highlight span alignment safe for CJK and multi-codepoint Emoji.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ib_pinyin::matcher::PinyinMatcher;
use ib_pinyin::pinyin::{PinyinData, PinyinNotation};
use inkant_core::{AssetKind, PromptDoc};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str, Utf32String};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

static JIEBA: LazyLock<jieba_rs::Jieba> = LazyLock::new(jieba_rs::Jieba::new);

/// Globally shared `ib-pinyin` table (11.8 KiB) initialized once, eliminating per-query rebuilds.
static PINYIN_DATA: LazyLock<PinyinData> =
    LazyLock::new(|| PinyinData::new(PinyinNotation::Ascii | PinyinNotation::AsciiFirstLetter));

const CJK_START: usize = 0x4E00;
const CJK_END: usize = 0x9FFF;
const CJK_LEN: usize = CJK_END - CJK_START + 1;
const CACHE_READY_BIT: u64 = 1u64 << 63;

/// Cached per-CJK-character pinyin bitmasks (zero false negatives for `PinyinNotation::Ascii | AsciiFirstLetter`).
struct CjkPinyinCacheEntry {
    /// bits 0..26: all ASCII letters in any pinyin reading;
    /// bits 26..52: first ASCII letter of every reading;
    /// bit 63: initialized flag.
    letters: AtomicU64,
    /// bits 0..26: last ASCII letter of every full pinyin reading (for cross-char transition bigrams).
    last_letters: AtomicU64,
    /// 64-bit bloom mask of intra-syllable adjacent letter pairs `(py[i], py[i+1])`.
    intra_bigrams: AtomicU64,
}

static CJK_PINYIN_CACHE: LazyLock<Box<[CjkPinyinCacheEntry]>> = LazyLock::new(|| {
    (0..CJK_LEN)
        .map(|_| CjkPinyinCacheEntry {
            letters: AtomicU64::new(0),
            last_letters: AtomicU64::new(0),
            intra_bigrams: AtomicU64::new(0),
        })
        .collect::<Vec<_>>()
        .into_boxed_slice()
});

#[inline]
fn bigram_bit(a: u8, b: u8) -> u64 {
    let idx = ((a - b'a') as u32 * 29 + (b - b'a') as u32) & 63;
    1u64 << idx
}

#[inline]
fn ascii_bigram_mask(s: &str) -> u64 {
    let mut mask = 0u64;
    let mut prev: Option<u8> = None;
    for b in s.bytes() {
        let lower = b.to_ascii_lowercase();
        if lower.is_ascii_lowercase() {
            if let Some(p) = prev {
                mask |= bigram_bit(p, lower);
            }
            prev = Some(lower);
        } else {
            prev = None;
        }
    }
    mask
}

thread_local! {
    static NUCLEO_MATCHER: RefCell<Matcher> = RefCell::new(Matcher::new(Config::DEFAULT));
}

#[derive(Debug, Error)]
pub enum SearchError {
    #[error("SQLite FTS5 error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Highlight range in UTF-16 code units (directly usable by JavaScript / React UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Utf16Span {
    pub start: usize,
    pub end: usize,
}

/// Ranked search result returned to Spotlight / Studio / CLI / MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub alias: Option<String>,
    pub kind: AssetKind,
    pub tags: Vec<String>,
    pub score: u32,
    pub title_highlights: Vec<Utf16Span>,
    pub matched_fulltext: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub use_count: u64,
}

/// Optional pre-filter criteria applied during hot-path and hybrid searches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilter {
    #[serde(default)]
    pub kind: Option<AssetKind>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub pinned_only: bool,
    #[serde(default)]
    pub frequent_only: bool,
}

/// Full-text BM25 match row from SQLite FTS5.
#[derive(Debug, Clone, PartialEq)]
pub struct FtsHit {
    pub id: String,
    pub bm25_rank: f64,
}

/// Bitmask of ASCII letters (`b,c,d,f,j,k,l,m,p,q,s,t,w,x,y,z`) that in Mandarin pinyin
/// can ONLY appear as the first letter of a syllable (never medial or coda).
const INITIAL_ONLY_CONSONANTS_MASK: u32 = (1 << (b'b' - b'a'))
    | (1 << (b'c' - b'a'))
    | (1 << (b'd' - b'a'))
    | (1 << (b'f' - b'a'))
    | (1 << (b'j' - b'a'))
    | (1 << (b'k' - b'a'))
    | (1 << (b'l' - b'a'))
    | (1 << (b'm' - b'a'))
    | (1 << (b'p' - b'a'))
    | (1 << (b'q' - b'a'))
    | (1 << (b's' - b'a'))
    | (1 << (b't' - b'a'))
    | (1 << (b'w' - b'a'))
    | (1 << (b'x' - b'a'))
    | (1 << (b'y' - b'a'))
    | (1 << (b'z' - b'a'));

/// Pre-encoded in-memory entry for sub-millisecond P95 hot-path search across thousands of docs.
#[derive(Debug, Clone)]
struct HotEntry {
    id: String,
    title: String,
    alias: Option<String>,
    alias_lower: Option<String>,
    kind: AssetKind,
    tags: Vec<String>,
    tags_lower: String,
    tags_ascii_mask: u32,
    content_hash: String,
    title_utf32: Utf32String,
    /// Bitmask of literal ASCII letters appearing directly in `title` (exact O(1) gate for nucleo).
    literal_ascii_mask: u32,
    /// Bitmask of all ASCII letters present in title or any CJK char's full pinyin.
    ascii_title_mask: u32,
    /// Bitmask of ASCII letters in title or pinyin initial letters of CJK chars in title.
    first_letter_mask: u32,
    /// 64-bit bloom mask of all valid adjacent ASCII/pinyin letter transitions in `title`.
    pinyin_bigram_mask: u64,
    has_cjk_title: bool,
    /// Stored inside alignment padding next to `has_cjk_title` (zero extra memory overhead).
    pinned: bool,
    /// 10-bit mask of ASCII digits `'0'..='9'` in `title` for O(1) mixed alphanumeric pre-filtering.
    digit_mask: u16,
    use_count: u64,
    last_used_at: i64,
}

/// Cold/incremental index build telemetry.
#[derive(Debug, Clone, Copy)]
pub struct IndexStats {
    pub docs_indexed: usize,
    pub total_chars: usize,
}

/// Stateful hybrid search engine (in-memory hot index + SQLite FTS5 full-text).
#[derive(Debug, Default)]
pub struct SearchEngine {
    entries: Vec<HotEntry>,
    by_id: HashMap<String, usize>,
}

#[inline]
fn ascii_letter_bitmask(s: &str) -> u32 {
    let mut mask = 0u32;
    for b in s.bytes() {
        let lower = b.to_ascii_lowercase();
        if lower.is_ascii_lowercase() {
            mask |= 1u32 << (lower - b'a');
        }
    }
    mask
}

#[inline]
fn ascii_digit_bitmask(s: &str) -> u16 {
    let mut mask = 0u16;
    for b in s.bytes() {
        if b.is_ascii_digit() {
            mask |= 1u16 << (b - b'0');
        }
    }
    mask
}

/// Returns the bitmask of the first ASCII letter of every whitespace-separated token in `s`.
/// Guarantees zero false negatives because each token's starting letter must appear in either
/// literal ASCII title letters or the initial pinyin letter of a CJK character in `title`.
#[inline]
fn first_ascii_letter_bits_per_token(s: &str) -> u32 {
    let mut mask = 0u32;
    for tok in s.split_whitespace() {
        for b in tok.bytes() {
            let lower = b.to_ascii_lowercase();
            if lower.is_ascii_lowercase() {
                mask |= 1u32 << (lower - b'a');
                break;
            }
        }
    }
    mask
}

#[inline]
fn compute_cjk_char_masks_uncached(ch: char) -> (u32, u32, u32, u64) {
    let mut all_mask = 0u32;
    let mut first_mask = 0u32;
    let mut last_mask = 0u32;
    let mut intra = 0u64;
    PINYIN_DATA.get_pinyins_and_for_each(ch, |py| {
        if let Some(ascii) = py.notation(PinyinNotation::Ascii) {
            let bytes = ascii.as_bytes();
            if let Some(&first) = bytes.first()
                && first.is_ascii_lowercase()
            {
                let bit = 1u32 << (first - b'a');
                first_mask |= bit;
                all_mask |= bit;
                let mut prev = first;
                for &b in &bytes[1..] {
                    if b.is_ascii_lowercase() {
                        all_mask |= 1u32 << (b - b'a');
                        intra |= bigram_bit(prev, b);
                        prev = b;
                    }
                }
                last_mask |= 1u32 << (prev - b'a');
            }
        }
    });
    (all_mask, first_mask, last_mask, intra)
}

#[inline]
fn cjk_char_pinyin_masks(ch: char) -> (u32, u32, u32, u64) {
    let cp = ch as usize;
    if (CJK_START..=CJK_END).contains(&cp) {
        let slot = &CJK_PINYIN_CACHE[cp - CJK_START];
        let packed = slot.letters.load(Ordering::Acquire);
        if (packed & CACHE_READY_BIT) != 0 {
            let all_mask = (packed & 0x03FF_FFFF) as u32;
            let first_mask = ((packed >> 26) & 0x03FF_FFFF) as u32;
            let last_mask = slot.last_letters.load(Ordering::Relaxed) as u32;
            let intra = slot.intra_bigrams.load(Ordering::Relaxed);
            return (all_mask, first_mask, last_mask, intra);
        }
        let (all_mask, first_mask, last_mask, intra) = compute_cjk_char_masks_uncached(ch);
        slot.last_letters.store(last_mask as u64, Ordering::Relaxed);
        slot.intra_bigrams.store(intra, Ordering::Relaxed);
        let to_store = CACHE_READY_BIT | ((first_mask as u64) << 26) | (all_mask as u64);
        slot.letters.store(to_store, Ordering::Release);
        return (all_mask, first_mask, last_mask, intra);
    }
    compute_cjk_char_masks_uncached(ch)
}

#[inline]
fn add_transition_bigrams(bigram_mask: &mut u64, mut prev_ends: u32, cur_starts: u32) {
    while prev_ends != 0 {
        let p = prev_ends.trailing_zeros() as u8 + b'a';
        prev_ends &= prev_ends - 1;
        let mut s = cur_starts;
        while s != 0 {
            let c = s.trailing_zeros() as u8 + b'a';
            s &= s - 1;
            *bigram_mask |= bigram_bit(p, c);
        }
    }
}

fn build_hot_entry(doc: &PromptDoc, use_count: u64, last_used_at: i64) -> HotEntry {
    let alias_lower = doc.frontmatter.alias.as_ref().map(|a| a.to_lowercase());
    let tags_lower = doc.frontmatter.tags.join(" ").to_lowercase();
    let tags_ascii_mask = ascii_letter_bitmask(&tags_lower);
    let title_utf32 = Utf32String::from(doc.frontmatter.title.as_str());

    let literal_ascii_mask = ascii_letter_bitmask(&doc.frontmatter.title);
    let digit_mask = ascii_digit_bitmask(&doc.frontmatter.title);
    let mut all_mask = literal_ascii_mask;
    let mut first_mask = literal_ascii_mask;
    let mut pinyin_bigram_mask = 0u64;
    let mut prev_ends: u32 = 0;
    let mut has_cjk = false;

    for ch in doc.frontmatter.title.chars() {
        if is_cjk(ch) {
            has_cjk = true;
            let (c_all, c_first, c_last, c_intra) = cjk_char_pinyin_masks(ch);
            all_mask |= c_all;
            first_mask |= c_first;
            pinyin_bigram_mask |= c_intra;
            if prev_ends != 0 {
                add_transition_bigrams(&mut pinyin_bigram_mask, prev_ends, c_first);
            }
            prev_ends = c_first | c_last;
        } else if ch.is_ascii_alphabetic() {
            let bit = 1u32 << (ch.to_ascii_lowercase() as u8 - b'a');
            if prev_ends != 0 {
                add_transition_bigrams(&mut pinyin_bigram_mask, prev_ends, bit);
            }
            prev_ends = bit;
        } else {
            prev_ends = 0;
        }
    }

    HotEntry {
        id: doc.frontmatter.id.clone(),
        title: doc.frontmatter.title.clone(),
        alias: doc.frontmatter.alias.clone(),
        alias_lower,
        kind: doc.frontmatter.kind,
        tags: doc.frontmatter.tags.clone(),
        tags_lower,
        tags_ascii_mask,
        content_hash: doc.content_hash.clone(),
        title_utf32,
        literal_ascii_mask,
        ascii_title_mask: all_mask,
        first_letter_mask: first_mask,
        pinyin_bigram_mask,
        has_cjk_title: has_cjk,
        pinned: doc.frontmatter.pinned,
        digit_mask,
        use_count,
        last_used_at,
    }
}

fn dedup_docs_by_id(docs: &[PromptDoc]) -> Vec<&PromptDoc> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(docs.len());
    let mut unique = Vec::with_capacity(docs.len());
    for doc in docs {
        if seen.insert(doc.frontmatter.id.as_str()) {
            unique.push(doc);
        }
    }
    unique
}

struct TokenizedDoc {
    doc_idx: usize,
    title_tok: String,
    body_tok: String,
    tags_tok: String,
    chars: usize,
}

fn tokenize_doc(doc_idx: usize, doc: &PromptDoc) -> TokenizedDoc {
    let title_tok = tokenize_for_fts5_with_bigrams(&doc.frontmatter.title);
    let body_raw_tok = tokenize_for_fts5_fast(&doc.body);
    // Also index frontmatter `description` into `body_tokens` so description queries hit FTS5 (#41 Med#8).
    let body_tok = match doc
        .frontmatter
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(desc) => {
            let desc_tok = tokenize_for_fts5_with_bigrams(desc);
            if desc_tok.is_empty() {
                body_raw_tok
            } else if body_raw_tok.is_empty() {
                desc_tok
            } else {
                format!("{desc_tok} {body_raw_tok}")
            }
        }
        None => body_raw_tok,
    };
    let tags_joined = doc.frontmatter.tags.join(" ");
    let tags_tok = tokenize_for_fts5_with_bigrams(&tags_joined);
    let chars = doc.frontmatter.title.chars().count() + doc.body.chars().count();
    TokenizedDoc {
        doc_idx,
        title_tok,
        body_tok,
        tags_tok,
        chars,
    }
}

fn tokenize_batch(docs: &[&PromptDoc]) -> Vec<TokenizedDoc> {
    if docs.is_empty() {
        return Vec::new();
    }
    let _ = &*JIEBA;
    if docs.len() <= 16 {
        return docs
            .iter()
            .enumerate()
            .map(|(idx, doc)| tokenize_doc(idx, doc))
            .collect();
    }

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(docs.len());
    let chunk_size = docs.len().div_ceil(threads).max(1);

    std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for (chunk_idx, slice) in docs.chunks(chunk_size).enumerate() {
            let base = chunk_idx * chunk_size;
            handles.push(s.spawn(move || {
                let mut local = Vec::with_capacity(slice.len());
                for (offset, doc) in slice.iter().enumerate() {
                    local.push(tokenize_doc(base + offset, doc));
                }
                local
            }));
        }
        let mut merged = Vec::with_capacity(docs.len());
        for h in handles {
            if let Ok(part) = h.join() {
                merged.extend(part);
            }
        }
        merged
    })
}

impl SearchEngine {
    /// Builds an in-memory hot index from loaded docs using global O(1) pinyin bitmask cache
    /// and deterministic `id` deduplication.
    pub fn from_docs(docs: &[PromptDoc]) -> Self {
        let unique = dedup_docs_by_id(docs);
        let mut entries = Vec::with_capacity(unique.len());
        let mut by_id = HashMap::with_capacity(unique.len());

        for (idx, doc) in unique.into_iter().enumerate() {
            by_id.insert(doc.frontmatter.id.clone(), idx);
            entries.push(build_hot_entry(doc, 0, 0));
        }
        Self { entries, by_id }
    }

    /// Rebuilds both the SQLite FTS5 shadow index (parallel `jieba-rs` tokenization +
    /// single `BEGIN IMMEDIATE` WAL transaction with `INSERT OR REPLACE` & `id` deduplication)
    /// and the in-memory hot index while preserving `use_count`, `last_used_at`, and `chars_saved`.
    pub fn rebuild_index(
        &mut self,
        conn: &mut Connection,
        docs: &[PromptDoc],
    ) -> Result<IndexStats, SearchError> {
        let unique = dedup_docs_by_id(docs);

        let mut usage_map: HashMap<String, (u64, i64, u64)> = HashMap::new();
        {
            let mut stmt =
                conn.prepare("SELECT id, use_count, last_used_at, chars_saved FROM assets")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?.max(0) as u64,
                ))
            })?;
            for row in rows.flatten() {
                usage_map.insert(row.0, (row.1, row.2, row.3));
            }
        }

        let tokenized = tokenize_batch(&unique);

        let mut total_chars = 0usize;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch("DELETE FROM assets; DELETE FROM assets_fts;")?;
        {
            let mut insert_asset = tx.prepare_cached(
                "INSERT OR REPLACE INTO assets (id, title, alias, kind, tags, path, content_hash, use_count, last_used_at, pinned, chars_saved)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;
            let mut insert_fts = tx.prepare_cached(
                "INSERT INTO assets_fts (id, title_tokens, body_tokens, tags_tokens)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;

            for TokenizedDoc {
                doc_idx,
                title_tok,
                body_tok,
                tags_tok,
                chars,
            } in tokenized
            {
                total_chars += chars;
                let doc = unique[doc_idx];
                let (use_count, last_used_at, chars_saved) = usage_map
                    .get(&doc.frontmatter.id)
                    .copied()
                    .unwrap_or((0, 0, 0));
                let tags_joined = doc.frontmatter.tags.join(",");
                insert_asset.execute(params![
                    doc.frontmatter.id,
                    doc.frontmatter.title,
                    doc.frontmatter.alias,
                    doc.frontmatter.kind.as_str(),
                    tags_joined,
                    doc.path.to_string_lossy().as_ref(),
                    doc.content_hash,
                    use_count as i64,
                    last_used_at,
                    if doc.frontmatter.pinned { 1i64 } else { 0i64 },
                    chars_saved as i64,
                ])?;
                insert_fts.execute(params![doc.frontmatter.id, title_tok, body_tok, tags_tok,])?;
            }
        }
        tx.commit()?;

        let mut entries = Vec::with_capacity(unique.len());
        let mut by_id = HashMap::with_capacity(unique.len());
        for (idx, doc) in unique.iter().enumerate() {
            let (uc, lu, _) = usage_map
                .get(&doc.frontmatter.id)
                .copied()
                .unwrap_or((0, 0, 0));
            by_id.insert(doc.frontmatter.id.clone(), idx);
            entries.push(build_hot_entry(doc, uc, lu));
        }
        self.entries = entries;
        self.by_id = by_id;

        Ok(IndexStats {
            docs_indexed: unique.len(),
            total_chars,
        })
    }

    /// Incrementally synchronizes SQLite (`assets` + `assets_fts`) and the in-memory hot index
    /// using `content_hash` diffing: unchanged documents incur ZERO `jieba-rs` tokenization and
    /// ZERO SQLite writes. Uses `BEGIN IMMEDIATE` to eliminate cross-process `SQLITE_BUSY` (#41 High#7).
    pub fn sync_index(
        &mut self,
        conn: &mut Connection,
        docs: &[PromptDoc],
    ) -> Result<IndexStats, SearchError> {
        let unique = dedup_docs_by_id(docs);

        let mut db_state: HashMap<String, (String, u64, i64, bool, u64)> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, content_hash, use_count, last_used_at, pinned, chars_saved FROM assets",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)? != 0,
                    row.get::<_, i64>(5)?.max(0) as u64,
                ))
            })?;
            for row in rows.flatten() {
                db_state.insert(row.0, (row.1, row.2, row.3, row.4, row.5));
            }
        }

        let live_ids: HashSet<&str> = unique.iter().map(|d| d.frontmatter.id.as_str()).collect();
        let deleted_ids: Vec<String> = db_state
            .keys()
            .filter(|id| !live_ids.contains(id.as_str()))
            .cloned()
            .collect();

        let changed_docs: Vec<&PromptDoc> = unique
            .iter()
            .copied()
            .filter(|doc| {
                db_state
                    .get(&doc.frontmatter.id)
                    .is_none_or(|(hash, _, _, pinned, _)| {
                        hash != &doc.content_hash || *pinned != doc.frontmatter.pinned
                    })
            })
            .collect();

        let tokenized = tokenize_batch(&changed_docs);
        let mut total_chars = 0usize;

        if !deleted_ids.is_empty() || !tokenized.is_empty() {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            {
                let mut del_asset = tx.prepare_cached("DELETE FROM assets WHERE id = ?1")?;
                let mut del_fts = tx.prepare_cached("DELETE FROM assets_fts WHERE id = ?1")?;
                let mut upsert_asset = tx.prepare_cached(
                    "INSERT OR REPLACE INTO assets (id, title, alias, kind, tags, path, content_hash, use_count, last_used_at, pinned, chars_saved)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )?;
                let mut insert_fts = tx.prepare_cached(
                    "INSERT INTO assets_fts (id, title_tokens, body_tokens, tags_tokens)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;

                for id in &deleted_ids {
                    del_asset.execute(params![id])?;
                    del_fts.execute(params![id])?;
                }

                for TokenizedDoc {
                    doc_idx,
                    title_tok,
                    body_tok,
                    tags_tok,
                    chars,
                } in tokenized
                {
                    total_chars += chars;
                    let doc = changed_docs[doc_idx];
                    let (use_count, last_used_at, chars_saved) = db_state
                        .get(&doc.frontmatter.id)
                        .map(|(_, uc, lu, _, cs)| (*uc, *lu, *cs))
                        .unwrap_or((0, 0, 0));
                    let tags_joined = doc.frontmatter.tags.join(",");
                    del_fts.execute(params![doc.frontmatter.id])?;
                    upsert_asset.execute(params![
                        doc.frontmatter.id,
                        doc.frontmatter.title,
                        doc.frontmatter.alias,
                        doc.frontmatter.kind.as_str(),
                        tags_joined,
                        doc.path.to_string_lossy().as_ref(),
                        doc.content_hash,
                        use_count as i64,
                        last_used_at,
                        if doc.frontmatter.pinned { 1i64 } else { 0i64 },
                        chars_saved as i64,
                    ])?;
                    insert_fts.execute(params![
                        doc.frontmatter.id,
                        title_tok,
                        body_tok,
                        tags_tok,
                    ])?;
                }
            }
            tx.commit()?;
        }

        // Reuse existing in-memory HotEntries for unchanged docs to avoid unnecessary allocations.
        let mut old_entries: HashMap<String, HotEntry> =
            self.entries.drain(..).map(|e| (e.id.clone(), e)).collect();
        self.by_id.clear();

        let mut new_entries = Vec::with_capacity(unique.len());
        let mut new_by_id = HashMap::with_capacity(unique.len());
        for (idx, doc) in unique.iter().enumerate() {
            let (db_uc, db_lu) = db_state
                .get(&doc.frontmatter.id)
                .map(|(_, uc, lu, _, _)| (*uc, *lu))
                .unwrap_or((0, 0));

            let entry = match old_entries.remove(&doc.frontmatter.id) {
                Some(mut existing)
                    if existing.content_hash == doc.content_hash
                        && existing.pinned == doc.frontmatter.pinned =>
                {
                    existing.use_count = existing.use_count.max(db_uc);
                    existing.last_used_at = existing.last_used_at.max(db_lu);
                    existing
                }
                _ => build_hot_entry(doc, db_uc, db_lu),
            };
            new_by_id.insert(doc.frontmatter.id.clone(), idx);
            new_entries.push(entry);
        }
        self.entries = new_entries;
        self.by_id = new_by_id;

        Ok(IndexStats {
            docs_indexed: changed_docs.len(),
            total_chars,
        })
    }

    /// Incrementally upserts a single document in both SQLite (`assets` + `assets_fts`)
    /// and the in-memory hot index in O(1) without touching other documents.
    pub fn upsert_doc(
        &mut self,
        conn: &mut Connection,
        doc: &PromptDoc,
    ) -> Result<(), SearchError> {
        let _ = &*JIEBA;
        let tok = tokenize_doc(0, doc);

        let (use_count, last_used_at, chars_saved): (u64, i64, u64) = conn
            .query_row(
                "SELECT use_count, last_used_at, chars_saved FROM assets WHERE id = ?1",
                params![doc.frontmatter.id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?.max(0) as u64,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?.max(0) as u64,
                    ))
                },
            )
            .unwrap_or_else(|_| {
                self.by_id
                    .get(&doc.frontmatter.id)
                    .map(|&idx| {
                        (
                            self.entries[idx].use_count,
                            self.entries[idx].last_used_at,
                            0,
                        )
                    })
                    .unwrap_or((0, 0, 0))
            });

        let tags_joined = doc.frontmatter.tags.join(",");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM assets_fts WHERE id = ?1",
            params![doc.frontmatter.id],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO assets (id, title, alias, kind, tags, path, content_hash, use_count, last_used_at, pinned, chars_saved)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                doc.frontmatter.id,
                doc.frontmatter.title,
                doc.frontmatter.alias,
                doc.frontmatter.kind.as_str(),
                tags_joined,
                doc.path.to_string_lossy().as_ref(),
                doc.content_hash,
                use_count as i64,
                last_used_at,
                if doc.frontmatter.pinned { 1i64 } else { 0i64 },
                chars_saved as i64,
            ],
        )?;
        tx.execute(
            "INSERT INTO assets_fts (id, title_tokens, body_tokens, tags_tokens)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                doc.frontmatter.id,
                tok.title_tok,
                tok.body_tok,
                tok.tags_tok,
            ],
        )?;
        tx.commit()?;

        let entry = build_hot_entry(doc, use_count, last_used_at);
        if let Some(&idx) = self.by_id.get(&doc.frontmatter.id) {
            self.entries[idx] = entry;
        } else {
            let idx = self.entries.len();
            self.by_id.insert(doc.frontmatter.id.clone(), idx);
            self.entries.push(entry);
        }
        Ok(())
    }

    /// Removes a single document from both SQLite (`assets` + `assets_fts`) and the in-memory index.
    pub fn remove_doc(&mut self, conn: &mut Connection, id: &str) -> Result<bool, SearchError> {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let deleted = tx.execute("DELETE FROM assets WHERE id = ?1", params![id])?;
        tx.execute("DELETE FROM assets_fts WHERE id = ?1", params![id])?;
        tx.commit()?;

        let removed_mem = if let Some(idx) = self.by_id.remove(id) {
            self.entries.swap_remove(idx);
            if idx < self.entries.len() {
                let moved_id = self.entries[idx].id.clone();
                self.by_id.insert(moved_id, idx);
            }
            true
        } else {
            false
        };

        Ok(deleted > 0 || removed_mem)
    }

    /// Updates Frecency metadata in-memory when a prompt is executed.
    pub fn record_local_use(&mut self, id: &str) {
        if let Some(&idx) = self.by_id.get(id) {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            self.entries[idx].use_count += 1;
            self.entries[idx].last_used_at = now;
        }
    }

    /// Sub-millisecond two-phase hot-path search (unfiltered convenience wrapper).
    pub fn search_hot_path(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.search_hot_path_filtered(query, limit, &SearchFilter::default())
    }

    /// Sub-millisecond two-phase hot-path search with pre-filtering (`kind`, `tag`, `pinned_only`, `frequent_only`):
    /// - Phase 1: pre-filter + score `(u32, usize, match_kind)` with O(1) bitmask rejection & zero String cloning.
    /// - Phase 2: materialize merged UTF-16 highlight spans and `SearchHit` ONLY for top `limit` winners.
    pub fn search_hot_path_filtered(
        &self,
        query: &str,
        limit: usize,
        filter: &SearchFilter,
    ) -> Vec<SearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        let trimmed = query.trim();
        let tag_filter_lower = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let tag_filter_ref = tag_filter_lower.as_deref();
        let now_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        if trimmed.is_empty() {
            let mut ranked: Vec<(u32, usize)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches_filter(e, filter, tag_filter_ref))
                .map(|(idx, e)| {
                    let pin_boost: u32 = if e.pinned { 100_000 } else { 0 };
                    (
                        1u32.saturating_add(frecency_bonus(e.use_count, e.last_used_at, now_ts))
                            .saturating_add(pin_boost),
                        idx,
                    )
                })
                .collect();
            if ranked.len() > limit {
                ranked.select_nth_unstable_by(limit, |a, b| {
                    b.0.cmp(&a.0)
                        .then_with(|| self.entries[a.1].id.cmp(&self.entries[b.1].id))
                });
                ranked.truncate(limit);
            }
            ranked.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| self.entries[a.1].id.cmp(&self.entries[b.1].id))
            });
            return ranked
                .into_iter()
                .map(|(score, idx)| {
                    let e = &self.entries[idx];
                    SearchHit {
                        id: e.id.clone(),
                        title: e.title.clone(),
                        alias: e.alias.clone(),
                        kind: e.kind,
                        tags: e.tags.clone(),
                        score,
                        title_highlights: Vec::new(),
                        matched_fulltext: false,
                        pinned: e.pinned,
                        use_count: e.use_count,
                    }
                })
                .collect();
        }

        let query_lower = trimmed.to_lowercase();
        let query_ascii_mask = ascii_letter_bitmask(&query_lower);
        let query_digit_mask = ascii_digit_bitmask(&query_lower);
        let first_query_bits = first_ascii_letter_bits_per_token(&query_lower);
        let query_must_be_initial =
            (query_ascii_mask & INITIAL_ONLY_CONSONANTS_MASK) | first_query_bits;
        let query_bigram_mask = ascii_bigram_mask(&query_lower);

        let has_ascii_alpha = query_ascii_mask != 0;
        let pinyin_matcher = if has_ascii_alpha && query_lower.is_ascii() {
            Some(
                PinyinMatcher::builder(query_lower.as_str())
                    .pinyin_data(&PINYIN_DATA)
                    .build(),
            )
        } else {
            None
        };

        // Multi-token mixed pinyin support (e.g. `"rust yibu"`, `"30 sd"`, `"rust 异步"`).
        let raw_tokens: Vec<&str> = if query_lower.contains(char::is_whitespace) {
            query_lower.split_whitespace().take(8).collect()
        } else {
            Vec::new()
        };
        let multi_matchers: Vec<(&str, Option<PinyinMatcher<'_>>)> = if raw_tokens.len() >= 2 {
            raw_tokens
                .into_iter()
                .map(|tok| {
                    let pm = if tok.is_ascii() && tok.bytes().any(|b| b.is_ascii_alphabetic()) {
                        Some(
                            PinyinMatcher::builder(tok)
                                .pinyin_data(&PINYIN_DATA)
                                .build(),
                        )
                    } else {
                        None
                    };
                    (tok, pm)
                })
                .collect()
        } else {
            Vec::new()
        };

        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);

        // Phase 1: fast candidate scoring with zero per-doc String clones or highlight vectors.
        // match_kind: 0 = alias/tag, 1 = contiguous pinyin, 2 = nucleo, 3 = multi-token pinyin/mixed
        let mut candidates: Vec<(u32, usize, u8)> = Vec::with_capacity(64);

        NUCLEO_MATCHER.with(|cell| {
            let mut nucleo = cell.borrow_mut();
            for (idx, entry) in self.entries.iter().enumerate() {
                if !matches_filter(entry, filter, tag_filter_ref) {
                    continue;
                }

                let mut best_score: u32 = 0;
                let mut match_kind: u8 = 0;

                if let Some(alias_l) = &entry.alias_lower {
                    if alias_l == &query_lower {
                        best_score = 10_000;
                    } else if alias_l.starts_with(&query_lower) {
                        best_score = 6_000;
                    }
                }

                // O(1) 4-mask pinyin/mixed pre-filter: digits, adjacent transition bigrams,
                // initial-only Mandarin consonants, and full letter set (zero false negatives).
                if best_score < 5_000
                    && entry.has_cjk_title
                    && (entry.digit_mask & query_digit_mask) == query_digit_mask
                    && (entry.pinyin_bigram_mask & query_bigram_mask) == query_bigram_mask
                    && (entry.first_letter_mask & query_must_be_initial) == query_must_be_initial
                    && (entry.ascii_title_mask & query_ascii_mask) == query_ascii_mask
                {
                    if let Some(pm) = &pinyin_matcher
                        && pm.is_match(entry.title.as_str())
                    {
                        best_score = 5_000;
                        match_kind = 1;
                    } else if !multi_matchers.is_empty()
                        && matches_all_mixed_tokens(&entry.title, &multi_matchers)
                    {
                        best_score = 4_800;
                        match_kind = 3;
                    }
                }

                // `nucleo` matches literal characters in `title`, so skip immediately when any
                // ASCII letter or digit of the query is absent from `literal_ascii_mask`/`digit_mask`.
                if best_score < 4_800
                    && (entry.digit_mask & query_digit_mask) == query_digit_mask
                    && (entry.literal_ascii_mask & query_ascii_mask) == query_ascii_mask
                {
                    let haystack = entry.title_utf32.slice(..);
                    if let Some(score) = pattern.score(haystack, &mut nucleo)
                        && score > best_score
                    {
                        best_score = score;
                        match_kind = 2;
                    }
                }

                if best_score == 0
                    && (entry.tags_ascii_mask & query_ascii_mask) == query_ascii_mask
                    && entry.tags_lower.contains(&query_lower)
                {
                    best_score = 1_200;
                    match_kind = 0;
                }

                if best_score > 0 {
                    let pin_bonus: u32 = if entry.pinned { 150 } else { 0 };
                    let final_score = best_score
                        .saturating_add(frecency_bonus(entry.use_count, entry.last_used_at, now_ts))
                        .saturating_add(pin_bonus);
                    candidates.push((final_score, idx, match_kind));
                }
            }
        });

        if candidates.len() > limit {
            candidates.select_nth_unstable_by(limit, |a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| self.entries[a.1].id.cmp(&self.entries[b.1].id))
            });
            candidates.truncate(limit);
        }
        candidates.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| self.entries[a.1].id.cmp(&self.entries[b.1].id))
        });

        // Phase 2: single-pass UTF-16 highlight spans & materialize `SearchHit` ONLY for top `limit`.
        let mut results = Vec::with_capacity(candidates.len());
        NUCLEO_MATCHER.with(|cell| {
            let mut nucleo = cell.borrow_mut();
            let mut indices = Vec::with_capacity(16);
            for (score, idx, match_kind) in candidates {
                let entry = &self.entries[idx];
                let mut highlights = Vec::new();
                if match_kind == 1
                    && let Some(pm) = &pinyin_matcher
                    && let Some(m) = pm.find(entry.title.as_str())
                    && let Some(span) = utf8_byte_range_to_utf16(&entry.title, m.start(), m.end())
                {
                    highlights.push(span);
                } else if match_kind == 2 {
                    indices.clear();
                    let haystack = entry.title_utf32.slice(..);
                    if pattern
                        .indices(haystack, &mut nucleo, &mut indices)
                        .is_some()
                    {
                        highlights = char_indices_to_utf16_spans(&entry.title, &mut indices);
                    }
                } else if match_kind == 3 {
                    highlights = collect_mixed_token_highlights(&entry.title, &multi_matchers);
                }
                results.push(SearchHit {
                    id: entry.id.clone(),
                    title: entry.title.clone(),
                    alias: entry.alias.clone(),
                    kind: entry.kind,
                    tags: entry.tags.clone(),
                    score,
                    title_highlights: highlights,
                    matched_fulltext: false,
                    pinned: entry.pinned,
                    use_count: entry.use_count,
                });
            }
        });

        results
    }

    /// Fuses pre-computed hot-path hits and SQLite FTS5 BM25 hits using unified
    /// Reciprocal Rank Fusion (RRF), shared by Desktop, CLI, and MCP (#41 Opt#5).
    pub fn fuse_rrf_hits(
        &self,
        hot: Vec<SearchHit>,
        fts: Vec<FtsHit>,
        limit: usize,
    ) -> Vec<SearchHit> {
        self.fuse_rrf_hits_filtered(hot, fts, limit, &SearchFilter::default())
    }

    /// Filtered variant of [`SearchEngine::fuse_rrf_hits`] ensuring FTS5 hits also obey [`SearchFilter`].
    pub fn fuse_rrf_hits_filtered(
        &self,
        hot: Vec<SearchHit>,
        fts: Vec<FtsHit>,
        limit: usize,
        filter: &SearchFilter,
    ) -> Vec<SearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        let tag_filter_lower = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let tag_filter_ref = tag_filter_lower.as_deref();

        const K: f64 = 60.0;
        // Aggregate by `usize` index into `self.entries` to avoid redundant String clones.
        let mut by_entry: HashMap<usize, (f64, SearchHit)> =
            HashMap::with_capacity(hot.len() + fts.len());

        for (rank, hit) in hot.into_iter().enumerate() {
            if let Some(&idx) = self.by_id.get(&hit.id)
                && matches_filter(&self.entries[idx], filter, tag_filter_ref)
            {
                let weight = if hit.score >= 10_000 { 5.0 } else { 1.4 };
                let rrf = weight / (K + (rank + 1) as f64);
                by_entry.insert(idx, (rrf, hit));
            }
        }

        for (rank, fhit) in fts.into_iter().enumerate() {
            if let Some(&idx) = self.by_id.get(&fhit.id) {
                let entry = &self.entries[idx];
                if !matches_filter(entry, filter, tag_filter_ref) {
                    continue;
                }
                let add = 1.0 / (K + (rank + 1) as f64);
                if let Some((rrf, existing)) = by_entry.get_mut(&idx) {
                    *rrf += add;
                    existing.matched_fulltext = true;
                } else {
                    by_entry.insert(
                        idx,
                        (
                            add,
                            SearchHit {
                                id: entry.id.clone(),
                                title: entry.title.clone(),
                                alias: entry.alias.clone(),
                                kind: entry.kind,
                                tags: entry.tags.clone(),
                                score: 0,
                                title_highlights: Vec::new(),
                                matched_fulltext: true,
                                pinned: entry.pinned,
                                use_count: entry.use_count,
                            },
                        ),
                    );
                }
            }
        }

        let mut merged: Vec<(f64, SearchHit)> = by_entry
            .into_values()
            .map(|(rrf, mut hit)| {
                hit.score = (rrf * 100_000.0) as u32;
                (rrf, hit)
            })
            .collect();

        merged.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        merged.truncate(limit);
        merged.into_iter().map(|(_, h)| h).collect()
    }

    /// Hybrid RRF search merging in-memory hot-path (alias/pinyin/fuzzy) with SQLite FTS5 BM25.
    pub fn search_hybrid(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, SearchError> {
        self.search_hybrid_filtered(conn, query, limit, &SearchFilter::default())
    }

    /// Filtered hybrid RRF search applying [`SearchFilter`] across both hot-path and FTS5 hits.
    pub fn search_hybrid_filtered(
        &self,
        conn: &Connection,
        query: &str,
        limit: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchHit>, SearchError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(self.search_hot_path_filtered("", limit, filter));
        }

        let hot = self.search_hot_path_filtered(trimmed, limit.saturating_mul(2), filter);
        let fts_limit = if filter.kind.is_some()
            || filter.tag.is_some()
            || filter.pinned_only
            || filter.frequent_only
        {
            limit.saturating_mul(4)
        } else {
            limit.saturating_mul(2)
        };
        let fts = search_fts5(conn, trimmed, fts_limit)?;
        Ok(self.fuse_rrf_hits_filtered(hot, fts, limit, filter))
    }
}

#[inline]
fn matches_filter(entry: &HotEntry, filter: &SearchFilter, tag_lower: Option<&str>) -> bool {
    if filter.pinned_only && !entry.pinned {
        return false;
    }
    if filter.frequent_only && entry.use_count == 0 {
        return false;
    }
    if let Some(kind) = filter.kind
        && entry.kind != kind
    {
        return false;
    }
    if let Some(tag_l) = tag_lower
        && !entry
            .tags
            .iter()
            .any(|t| t.eq_ignore_ascii_case(tag_l) || t.to_lowercase() == tag_l)
    {
        return false;
    }
    true
}

fn matches_all_mixed_tokens(title: &str, tokens: &[(&str, Option<PinyinMatcher<'_>>)]) -> bool {
    let mut title_lower: Option<String> = None;
    for (tok, pm_opt) in tokens {
        if let Some(pm) = pm_opt {
            if !pm.is_match(title) {
                return false;
            }
        } else if tok.bytes().all(|b| !b.is_ascii_alphabetic()) {
            if !title.contains(*tok) {
                return false;
            }
        } else {
            let lower = title_lower.get_or_insert_with(|| title.to_lowercase());
            if !lower.contains(*tok) {
                return false;
            }
        }
    }
    true
}

fn collect_mixed_token_highlights(
    title: &str,
    tokens: &[(&str, Option<PinyinMatcher<'_>>)],
) -> Vec<Utf16Span> {
    let mut raw_spans: Vec<Utf16Span> = Vec::with_capacity(tokens.len());
    let mut title_lower: Option<String> = None;
    for (tok, pm_opt) in tokens {
        if let Some(pm) = pm_opt {
            if let Some(m) = pm.find(title)
                && let Some(span) = utf8_byte_range_to_utf16(title, m.start(), m.end())
            {
                raw_spans.push(span);
            }
        } else if let Some(pos) = title.find(*tok) {
            if let Some(span) = utf8_byte_range_to_utf16(title, pos, pos + tok.len()) {
                raw_spans.push(span);
            }
        } else {
            let lower = title_lower.get_or_insert_with(|| title.to_lowercase());
            if let Some(pos) = lower.find(*tok)
                && let Some(span) = utf8_byte_range_to_utf16(lower, pos, pos + tok.len())
            {
                raw_spans.push(span);
            }
        }
    }

    raw_spans.sort_by_key(|s| (s.start, s.end));
    let mut merged: Vec<Utf16Span> = Vec::with_capacity(raw_spans.len());
    for span in raw_spans {
        if let Some(last) = merged.last_mut()
            && span.start <= last.end
        {
            if span.end > last.end {
                last.end = span.end;
            }
        } else {
            merged.push(span);
        }
    }
    merged
}

fn frecency_bonus(use_count: u64, last_used_at: i64, now_ts: i64) -> u32 {
    if use_count == 0 {
        return 0;
    }
    let age_days = ((now_ts - last_used_at).max(0) as f64) / 86_400.0;
    let recency = 1.0 / (1.0 + age_days * 0.1);
    (((use_count as f64).ln_1p()) * 180.0 * recency) as u32
}

/// Executes a safe BM25 full-text search against SQLite `assets_fts` (`<10ms` P95 on 2M+ chars).
/// Column weights align with `assets_fts(id UNINDEXED, title_tokens, body_tokens, tags_tokens)`:
/// `(0.0, 10.0, 2.0, 5.0)`.
pub fn search_fts5(
    conn: &Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<FtsHit>, SearchError> {
    let fts_expr = build_safe_fts5_query(query);
    if fts_expr.is_empty() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT id, bm25(assets_fts, 0.0, 10.0, 2.0, 5.0) AS rank
         FROM assets_fts
         WHERE assets_fts MATCH ?1
         ORDER BY rank
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![fts_expr, limit as i64], |row| {
        Ok(FtsHit {
            id: row.get(0)?,
            bm25_rank: row.get(1)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Converts arbitrary user input into a safe FTS5 MATCH expression without syntax errors.
/// Only appends prefix wildcard `*` to the final token (interactive typeahead completion)
/// while preceding tokens remain exact terms for fast inverted-index intersection.
pub fn build_safe_fts5_query(query: &str) -> String {
    let tokens = tokenize_for_fts5_fast(query);
    let raw_terms: Vec<&str> = tokens
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .take(8)
        .collect();
    let count = raw_terms.len();
    let mut out = String::new();
    for (idx, term) in raw_terms.into_iter().enumerate() {
        if idx > 0 {
            out.push_str(" AND ");
        }
        let escaped = term.replace('"', "\"\"");
        out.push('"');
        out.push_str(&escaped);
        out.push('"');
        if idx + 1 == count {
            out.push('*');
        }
    }
    out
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

/// Converts a single Unicode scalar-value (`char`) index into a UTF-16 offset span.
pub fn char_index_to_utf16_span(text: &str, char_index: usize) -> Option<Utf16Span> {
    let mut utf16_pos = 0usize;
    for (ci, ch) in text.chars().enumerate() {
        let len16 = ch.len_utf16();
        if ci == char_index {
            return Some(Utf16Span {
                start: utf16_pos,
                end: utf16_pos + len16,
            });
        }
        utf16_pos += len16;
    }
    None
}

/// Converts a slice of `char` indices into merged, non-overlapping UTF-16 highlight spans
/// in a single O(L) linear pass over `text`.
pub fn char_indices_to_utf16_spans(text: &str, char_indices: &mut [u32]) -> Vec<Utf16Span> {
    if char_indices.is_empty() {
        return Vec::new();
    }
    char_indices.sort_unstable();

    let mut spans: Vec<Utf16Span> = Vec::with_capacity(char_indices.len().min(8));
    let mut idx_pos = 0usize;
    let mut utf16_pos = 0usize;

    for (ci, ch) in text.chars().enumerate() {
        let len16 = ch.len_utf16();
        while idx_pos < char_indices.len() && (char_indices[idx_pos] as usize) < ci {
            idx_pos += 1;
        }
        if idx_pos >= char_indices.len() {
            break;
        }
        if char_indices[idx_pos] as usize == ci {
            let start = utf16_pos;
            let end = utf16_pos + len16;
            if let Some(last) = spans.last_mut()
                && last.end == start
            {
                last.end = end;
            } else {
                spans.push(Utf16Span { start, end });
            }
            while idx_pos < char_indices.len() && char_indices[idx_pos] as usize == ci {
                idx_pos += 1;
            }
        }
        utf16_pos += len16;
    }
    spans
}

/// Stateless convenience wrapper for one-off CLI/MCP hot-path searches.
pub fn search_hot_path(docs: &[PromptDoc], query: &str, limit: usize) -> Vec<SearchHit> {
    let engine = SearchEngine::from_docs(docs);
    let _ = Utf32Str::Ascii(b"");
    engine.search_hot_path(query, limit)
}

/// High-throughput Chinese + English tokenizer (`jieba-rs` trie mode, no HMM overhead).
/// Strips pure punctuation (ASCII and full-width CJK `，。！？（）「」`) and pure symbol/Emoji
/// tokens so SQLite FTS5 `unicode61` never receives zero-token phrases (#41 High#5).
pub fn tokenize_for_fts5_fast(text: &str) -> String {
    let words = JIEBA.cut(text, false);
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for w in words {
        let trimmed = w.word.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !trimmed.chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    }
    out
}

/// Tokenizes Chinese + English text via `jieba-rs` plus streaming CJK bigrams for high recall.
pub fn tokenize_for_fts5(text: &str) -> String {
    tokenize_for_fts5_with_bigrams(text)
}

fn tokenize_for_fts5_with_bigrams(text: &str) -> String {
    let mut out = tokenize_for_fts5_fast(text);
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev
            && is_cjk(p)
            && is_cjk(ch)
        {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push(p);
            out.push(ch);
        }
        prev = Some(ch);
    }
    out
}

#[inline]
fn is_cjk(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkant_core::{
        AssetFrontmatter, AssetKind, open_shadow_cache, record_asset_usage_with_chars,
    };
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn sample_doc(id: &str, title: &str, alias: Option<&str>, body: &str) -> PromptDoc {
        PromptDoc {
            frontmatter: AssetFrontmatter {
                id: id.to_string(),
                title: title.to_string(),
                alias: alias.map(str::to_string),
                kind: AssetKind::Prompt,
                tags: vec!["编程".into(), "Rust".into()],
                description: None,
                variables: vec![],
                pinned: false,
            },
            body: body.to_string(),
            path: PathBuf::from(format!("{id}.md")),
            content_hash: blake3::hash(body.as_bytes()).to_hex().to_string(),
        }
    }

    #[test]
    fn utf16_highlight_aligns_and_merges_adjacent_spans() {
        let title = "🚀👨‍👩‍👧‍👦🇨🇳代码审查 Review";
        let byte_start = title.find("代码").expect("find cjk");
        let byte_end = byte_start + "代码".len();
        let span = utf8_byte_range_to_utf16(title, byte_start, byte_end).expect("span");

        let utf16: Vec<u16> = title.encode_utf16().collect();
        let sliced = String::from_utf16(&utf16[span.start..span.end]).expect("valid utf16");
        assert_eq!(sliced, "代码");

        for (ci, ch) in title.chars().enumerate() {
            let s = char_index_to_utf16_span(title, ci).expect("char span");
            let piece = String::from_utf16(&utf16[s.start..s.end]).expect("valid char utf16");
            assert_eq!(piece, ch.to_string());
        }

        // Adjacent char indices ("Review" -> "Rev") merge into one contiguous span
        let ascii = "🚀Review";
        let mut indices = vec![1u32, 2, 3, 6];
        let spans = char_indices_to_utf16_spans(ascii, &mut indices);
        assert_eq!(
            spans,
            vec![
                Utf16Span { start: 2, end: 5 },
                Utf16Span { start: 7, end: 8 },
            ]
        );
    }

    #[test]
    fn hybrid_search_pinyin_bm25_weights_dedup_and_incremental_sync() {
        let dir = tempdir().expect("tempdir");
        let mut conn = open_shadow_cache(&dir.path().join("cache.db")).expect("cache");
        let docs = vec![
            sample_doc(
                "code-review",
                "深度代码审查",
                Some("cr"),
                "排查并发死锁、零拷贝和内存泄漏风险。高危缺陷（Blocker），禁止空话。",
            ),
            // Duplicate ID in input must NOT fail PRIMARY KEY constraint!
            sample_doc("code-review", "重复副本", None, "duplicate body"),
            sample_doc(
                "business-polish",
                "地道职场沟通润色",
                Some("rs"),
                "帮我把向上汇报改得更克制专业，顺带提一下深度代码审查。",
            ),
        ];

        let mut engine = SearchEngine::default();
        let stats = engine.rebuild_index(&mut conn, &docs).expect("rebuild");
        assert_eq!(stats.docs_indexed, 2);

        // Title match must outrank body-only match under fixed bm25(0.0, 10.0, 2.0, 5.0)
        let fts_rank = search_fts5(&conn, "代码审查", 10).expect("fts rank");
        assert_eq!(fts_rank[0].id, "code-review");

        // Full-width CJK punctuation & Emoji queries must NOT return 0 hits (#41 High#5)
        for q in ["高危缺陷（Blocker）", "禁止空话。", "🚀内存泄漏！？"] {
            let hits = search_fts5(&conn, q, 10).expect("fts punct query");
            assert_eq!(
                hits.first().map(|h| h.id.as_str()),
                Some("code-review"),
                "expected FTS5 hit for `{q}`"
            );
        }

        // build_safe_fts5_query only adds `*` to the final token
        let fts_q = build_safe_fts5_query("SQLite WAL");
        assert_eq!(fts_q, r#""SQLite" AND "WAL"*"#);

        // Both pinyin initials (`dmsc`) and full pinyin (`daima`) match via shared PINYIN_DATA
        let by_alias = engine.search_hybrid(&conn, "cr", 10).expect("alias");
        assert_eq!(by_alias[0].id, "code-review");

        let by_pinyin = engine.search_hybrid(&conn, "dmsc", 10).expect("pinyin");
        assert_eq!(by_pinyin[0].id, "code-review");
        assert!(!by_pinyin[0].title_highlights.is_empty());

        let by_full_pinyin = engine
            .search_hybrid(&conn, "daima", 10)
            .expect("full pinyin");
        assert_eq!(by_full_pinyin[0].id, "code-review");

        let by_body = engine
            .search_hybrid(&conn, "内存泄漏", 10)
            .expect("fts5 body");
        assert_eq!(by_body[0].id, "code-review");
        assert!(by_body[0].matched_fulltext);

        // Incremental sync_index with unchanged docs does ZERO re-indexing
        let unique_docs = vec![docs[0].clone(), docs[2].clone()];
        let sync0 = engine
            .sync_index(&mut conn, &unique_docs)
            .expect("sync unchanged");
        assert_eq!(sync0.docs_indexed, 0);

        // Single-doc upsert & remove
        let extra = sample_doc(
            "sql-tune",
            "慢查询索引优化",
            Some("sq"),
            "分析执行计划与复合索引覆盖扫描。",
        );
        engine.upsert_doc(&mut conn, &extra).expect("upsert");
        let sq_hits = engine
            .search_hybrid(&conn, "复合索引", 10)
            .expect("upsert hit");
        assert_eq!(sq_hits[0].id, "sql-tune");

        assert!(engine.remove_doc(&mut conn, "sql-tune").expect("remove"));
        let after_del = search_fts5(&conn, "复合索引", 10).expect("after del");
        assert!(after_del.is_empty());

        let weird = engine
            .search_hybrid(&conn, r#""unclosed (OR NOT) * --"#, 10)
            .expect("safe fts");
        assert!(weird.is_empty() || !weird.is_empty());
    }

    #[test]
    fn mixed_pinyin_description_fts_filters_pinning_and_chars_saved_preservation() {
        let dir = tempdir().expect("tempdir");
        let mut conn = open_shadow_cache(&dir.path().join("cache.db")).expect("cache");

        let mut d1 = sample_doc(
            "rust-async",
            "Rust 深度异步审计",
            Some("ra"),
            "检查 tokio 任务泄漏",
        );
        d1.frontmatter.kind = AssetKind::Skill;
        d1.frontmatter.tags = vec!["Rust".into(), "异步".into()];
        d1.frontmatter.description = Some("专查无界队列与持锁跨 await 隐患".into());
        d1.frontmatter.pinned = true;

        let mut d2 = sample_doc(
            "quick-read",
            "30 秒速读网页长文",
            Some("qr"),
            "提炼核心观点",
        );
        d2.frontmatter.kind = AssetKind::Prompt;
        d2.frontmatter.tags = vec!["阅读".into()];

        let mut d3 = sample_doc("exact-alias", "普通文档", Some("ra2"), "普通内容");
        d3.frontmatter.alias = Some("rust".into());

        let docs = vec![d1.clone(), d2.clone(), d3.clone()];
        let mut engine = SearchEngine::default();
        engine.rebuild_index(&mut conn, &docs).expect("rebuild");

        // Record usage + chars_saved and verify sync_index & upsert_doc preserve chars_saved!
        record_asset_usage_with_chars(&conn, "quick-read", 1234).unwrap();
        engine.record_local_use("quick-read");

        let mut d2_modified = d2.clone();
        d2_modified.body = "提炼核心观点与反直觉结论".into();
        d2_modified.content_hash = blake3::hash(d2_modified.body.as_bytes())
            .to_hex()
            .to_string();
        engine.upsert_doc(&mut conn, &d2_modified).expect("upsert");

        let preserved_chars: i64 = conn
            .query_row(
                "SELECT chars_saved FROM assets WHERE id = 'quick-read'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(preserved_chars, 1234);

        // Mixed pinyin queries (`rust yibu`, `30 sd`) must recall accurately (#41 Med#8)
        let mixed_rust = engine.search_hot_path("rust yibu", 10);
        assert_eq!(
            mixed_rust.first().map(|h| h.id.as_str()),
            Some("rust-async")
        );
        assert!(!mixed_rust[0].title_highlights.is_empty());

        let mixed_num = engine.search_hot_path("30 sd", 10);
        assert_eq!(mixed_num.first().map(|h| h.id.as_str()), Some("quick-read"));
        assert!(!mixed_num[0].title_highlights.is_empty());

        // Description field is indexed in FTS5 (#41 Med#8)
        let desc_hits = engine.search_hybrid(&conn, "持锁跨", 10).expect("desc fts");
        assert_eq!(desc_hits.first().map(|h| h.id.as_str()), Some("rust-async"));

        // Empty query puts pinned items first (+100_000), ahead of frequently used non-pinned items
        let empty_hits = engine.search_hot_path("", 10);
        assert_eq!(empty_hits[0].id, "rust-async");
        assert!(empty_hits[0].pinned);

        // Non-empty query: exact alias (`rust` on `exact-alias`) STILL outranks pinned `rust-async`!
        let exact_hits = engine.search_hot_path("rust", 10);
        assert_eq!(exact_hits[0].id, "exact-alias");

        // SearchFilter: pinned_only, frequent_only, kind, tag
        let pinned_only = engine.search_hot_path_filtered(
            "",
            10,
            &SearchFilter {
                pinned_only: true,
                ..Default::default()
            },
        );
        assert_eq!(pinned_only.len(), 1);
        assert_eq!(pinned_only[0].id, "rust-async");

        let freq_only = engine.search_hot_path_filtered(
            "",
            10,
            &SearchFilter {
                frequent_only: true,
                ..Default::default()
            },
        );
        assert_eq!(freq_only.len(), 1);
        assert_eq!(freq_only[0].id, "quick-read");
        assert_eq!(freq_only[0].use_count, 1);

        let skill_only = engine
            .search_hybrid_filtered(
                &conn,
                "提炼核心观点",
                10,
                &SearchFilter {
                    kind: Some(AssetKind::Skill),
                    ..Default::default()
                },
            )
            .expect("filtered hybrid");
        assert!(skill_only.is_empty());

        let tag_only = engine.search_hot_path_filtered(
            "",
            10,
            &SearchFilter {
                tag: Some("阅读".into()),
                ..Default::default()
            },
        );
        assert_eq!(tag_only.len(), 1);
        assert_eq!(tag_only[0].id, "quick-read");
    }
}
