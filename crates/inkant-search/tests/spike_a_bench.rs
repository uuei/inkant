//! Spike A verification test:
//! Generates 2,000 bilingual Markdown prompts (>= 2,000,000 chars) and asserts:
//! - Cold SQLite WAL + FTS5 (jieba-rs) index build < 1.5s (in release mode)
//! - Hot-path pinyin initial / fuzzy search P95 < 2ms (in release mode)
//! - FTS5 full-text search P95 < 10ms (in release mode)
//! - UTF-16 highlight offset alignment with CJK & Emoji 100% accurate

use std::path::PathBuf;
use std::time::Instant;

use inkant_core::{AssetFrontmatter, AssetKind, PromptDoc, open_shadow_cache};
use inkant_search::{SearchEngine, search_fts5, utf8_byte_range_to_utf16};
use tempfile::tempdir;

fn generate_2m_char_corpus(count: usize) -> Vec<PromptDoc> {
    let titles = [
        "深度代码审查与并发安全审计",
        "地道职场沟通润色与邮件改写",
        "架构权衡分析与微服务拆分方案",
        "SQL 慢查询诊断与复合索引优化",
        "多模型提示词对比与结构化精炼",
        "周报高密度成果提炼与汇报模板",
        "长文网页速读与反直觉观点抽取",
        "报错堆栈根因定位与排障清单",
    ];
    let paragraph = "在现代 Rust 与人工智能智能体（AI Agent）工程实践中，本地优先（Local-First）的数据主权、毫秒级响应与零锁定 Markdown 资产至关重要。本模板用于系统性排查并发锁竞争、SQLite WAL 写冲突、异步取消安全、上下文窗口膨胀以及跨平台 Windows/macOS/Linux 剪贴板事务恢复等核心工程挑战，并输出可直接落地的最小重构代码与量化基准验证脚本。";
    // Each doc body > 1,050 chars so 2,000 docs > 2,100,000 chars.
    let long_body = format!(
        "{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}\n\n{paragraph}"
    );

    (0..count)
        .map(|i| {
            let base_title = titles[i % titles.len()];
            let title = format!("🚀{base_title} #{i:04}");
            let body = format!(
                "{long_body}\n\n唯一标识词条：token_marker_{i:04}，专属关键词：墨咒引擎优化_{i:04}。"
            );
            let alias = if i < 20 {
                Some(format!("p{i}"))
            } else {
                None
            };
            PromptDoc {
                frontmatter: AssetFrontmatter {
                    id: format!("prompt-{i:04}"),
                    title,
                    alias,
                    kind: if i % 10 == 0 {
                        AssetKind::Skill
                    } else {
                        AssetKind::Prompt
                    },
                    tags: vec!["Rust".into(), "性能".into(), format!("tag{}", i % 12)],
                    description: Some("Spike A 200万字压测语料".into()),
                    variables: vec![],
                    pinned: false,
                },
                content_hash: blake3::hash(body.as_bytes()).to_hex().to_string(),
                body,
                path: PathBuf::from(format!("prompt-{i:04}.md")),
            }
        })
        .collect()
}

fn percentile_ms(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let idx = (((samples.len() as f64) * p).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len().saturating_sub(1));
    samples[idx]
}

#[test]
fn spike_a_two_million_chars_search_and_index_gates() {
    let docs = generate_2m_char_corpus(2_000);
    let total_chars: usize = docs
        .iter()
        .map(|d| d.frontmatter.title.chars().count() + d.body.chars().count())
        .sum();
    assert!(
        total_chars >= 2_000_000,
        "corpus must be >= 2,000,000 chars, got {total_chars}"
    );

    let dir = tempdir().expect("tempdir");
    let mut conn = open_shadow_cache(&dir.path().join("spike_a.db")).expect("open cache");
    let mut engine = SearchEngine::default();

    // 1. Cold index build benchmark
    let t0 = Instant::now();
    let stats = engine.rebuild_index(&mut conn, &docs).expect("rebuild");
    let cold_index_secs = t0.elapsed().as_secs_f64();
    assert_eq!(stats.docs_indexed, 2_000);

    // 2. Hot-path pinyin initial & fuzzy search benchmark (50 queries)
    let hot_queries = [
        "dmsc", "zcr", "jgqh", "sql", "zb", "p5", "bcdc", "lwyd", "mc", "cr",
    ];
    let mut hot_latencies_ms = Vec::with_capacity(50);
    for round in 0..5 {
        for q in &hot_queries {
            let t = Instant::now();
            let hits = engine.search_hot_path(q, 20);
            let elapsed_ms = t.elapsed().as_secs_f64() * 1000.0;
            hot_latencies_ms.push(elapsed_ms);
            if round == 0 && (*q == "dmsc" || *q == "p5") {
                assert!(!hits.is_empty(), "expected hits for {q}");
                if *q == "dmsc" {
                    // Verify UTF-16 highlight span aligns cleanly despite leading 🚀 Emoji
                    let h = &hits[0];
                    let utf16: Vec<u16> = h.title.encode_utf16().collect();
                    for span in &h.title_highlights {
                        let piece = String::from_utf16(&utf16[span.start..span.end])
                            .expect("valid UTF-16 slice");
                        assert!(!piece.is_empty());
                    }
                }
            }
        }
    }
    let hot_p50 = percentile_ms(&mut hot_latencies_ms, 0.50);
    let hot_p95 = percentile_ms(&mut hot_latencies_ms, 0.95);

    // 3. FTS5 full-text search benchmark (40 queries across 2M+ chars)
    let fts_queries = [
        "并发锁竞争",
        "剪贴板事务",
        "token_marker_1234",
        "墨咒引擎优化_0777",
        "SQLite WAL",
        "重构代码",
        "上下文窗口",
        "数据主权",
    ];
    let mut fts_latencies_ms = Vec::with_capacity(40);
    for _ in 0..5 {
        for q in &fts_queries {
            let t = Instant::now();
            let hits = search_fts5(&conn, q, 20).expect("fts5 search");
            let elapsed_ms = t.elapsed().as_secs_f64() * 1000.0;
            fts_latencies_ms.push(elapsed_ms);
            assert!(!hits.is_empty(), "expected FTS5 hits for {q}");
        }
    }
    let fts_p50 = percentile_ms(&mut fts_latencies_ms, 0.50);
    let fts_p95 = percentile_ms(&mut fts_latencies_ms, 0.95);

    // Verify UTF-16 alignment on exact known byte range with emoji
    let sample = "🚀深度代码审查";
    let bs = sample.find("代码").unwrap();
    let span = utf8_byte_range_to_utf16(sample, bs, bs + "代码".len()).unwrap();
    assert_eq!(span.start, 4); // 🚀(2) + 深(1) + 度(1) = 4
    assert_eq!(span.end, 6);

    println!(
        "[SPIKE A] docs=2000 chars={total_chars} cold_index={cold_index_secs:.3}s hot_p50={hot_p50:.3}ms hot_p95={hot_p95:.3}ms fts5_p50={fts_p50:.3}ms fts5_p95={fts_p95:.3}ms"
    );

    // Enforce strict production gates in release mode (debug builds are ~10x slower).
    if !cfg!(debug_assertions) {
        assert!(
            cold_index_secs < 1.5,
            "Spike A gate failed: cold_index {cold_index_secs:.3}s >= 1.5s"
        );
        assert!(
            hot_p95 < 2.0,
            "Spike A gate failed: hot_p95 {hot_p95:.3}ms >= 2.0ms"
        );
        assert!(
            fts_p95 < 10.0,
            "Spike A gate failed: fts5_p95 {fts_p95:.3}ms >= 10.0ms"
        );
    }
}
