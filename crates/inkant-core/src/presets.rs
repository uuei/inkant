//! 12 high-craft bilingual starter cards (Prompts, Personas, Skills, Rules)
//! enabling the 5-second zero-jargon onboarding & 10-second interactive playground.

use std::path::Path;

use crate::{AssetFrontmatter, AssetKind, CoreError, PromptDoc, VariableSpec, write_atomic};

/// Returns the 12 curated bilingual starter cards shipped with Inkant.
pub fn starter_cards() -> Vec<PromptDoc> {
    let raw_cards: Vec<(&str, &str)> = vec![
        (
            "code-review.md",
            r#"---
id: code-review
title: 深度代码审查（安全与性能）
alias: cr
kind: prompt
tags: [编程, 审查, Rust]
description: 找出代码中的高危缺陷、并发安全隐患与可量化性能瓶颈。
variables:
  - name: language
    label: 编程语言
    type: select
    options: [Rust, TypeScript, Python, Go, Java]
    default: Rust
  - name: focus
    label: 重点维度
    type: select
    options: [并发与安全, 性能与内存, 架构与可读性]
    default: 并发与安全
  - name: code
    label: 待审查代码
    type: textarea
    source: clipboard
---

你是一位拥有 15 年经验的 {{ language }} 首席架构师。请对以下代码执行严苛的 Code Review，重点排查「{{ focus }}」：

1. **高危缺陷（Blocker）**：指出具体行号、触发条件与直接修复代码；
2. **性能与资源**：找出多余分配、锁竞争或 I/O 阻塞点；
3. **最简重构**：给出不超过 15 行的关键改进代码，禁止空话。

```{{ language | lower }}
{{ code }}
```
"#,
        ),
        (
            "business-polish.md",
            r#"---
id: business-polish
title: 地道职场沟通润色
alias: rs
kind: prompt
tags: [写作, 沟通, 职场]
description: 把生硬草稿改写成自然专业、零 AI 味的微信/邮件消息。
variables:
  - name: tone
    label: 沟通语气
    type: select
    options: [直接高效, 礼貌克制, 向上汇报, 委婉拒绝]
    default: 直接高效
  - name: draft
    label: 原始草稿
    type: textarea
    source: clipboard
---

请把下面这段草稿改写得自然、得体、零 AI 味，语气保持「{{ tone }}」：
- 完整保留原始事实与诉求，不擅自添加未提及的承诺；
- 同时输出 **即时消息版（适合微信/飞书，3 句以内）** 和 **正式邮件版**。

原始草稿：
{{ draft }}
"#,
        ),
        (
            "bilingual-translate.md",
            r#"---
id: bilingual-translate
title: 信达雅中英双向精翻
alias: fy
kind: prompt
tags: [翻译, 双语, 效率]
description: 自动识别中英文，按目标场景输出地道译文并标注关键术语。
variables:
  - name: style
    label: 译文风格
    type: select
    options: [技术文档, 商务邮件, 社媒自然口语, 学术论文]
    default: 技术文档
  - name: text
    label: 待翻译内容
    type: textarea
    source: clipboard
---

请将以下内容进行中英双向精准翻译（中文译为地道英文，英文译为自然中文），风格定位「{{ style }}」：
- 专有名词与代码标识符保持原样；
- 仅输出最终译文；若存在易歧义术语，在末尾用 1 行附注说明。

原文：
{{ text }}
"#,
        ),
        (
            "git-commit.md",
            r#"---
id: git-commit
title: Conventional Git Commit 生成器
alias: gc
kind: prompt
tags: [编程, Git, 效率]
description: 结合当前项目 Git Diff 生成清晰规范的中英文提交信息。
variables:
  - name: lang
    label: 提交语言
    type: select
    options: [English, 中文]
    default: English
  - name: diff
    label: 变更 Diff
    type: textarea
    source: git.diff
---

根据下方 `git diff`，生成符合 Conventional Commits 规范的提交信息（语言：{{ lang }}）：
- 第一行 `<type>(<scope>): <subject>` 不超过 72 字符，直指动机而非复述文件名；
- 正文用 2~4 条精炼要点说明核心改动与风险点。

```diff
{{ diff }}
```
"#,
        ),
        (
            "bug-triage.md",
            r#"---
id: bug-triage
title: 报错日志根因定位与修复
alias: bg
kind: prompt
tags: [编程, 调试, 排障]
description: 把红字堆栈翻译成大白话根因 + 按概率排序的 1-2-3 排查方案。
variables:
  - name: stack
    label: 报错日志
    type: textarea
    source: clipboard
  - name: context
    label: 补充环境（可选）
    type: text
    default: Windows 11 / Rust & TypeScript
---

请分析下方报错日志（运行环境：{{ context }}）：
1. 用 2 句话大白话解释**直接原因**与**最可能的根本原因**；
2. 给出按命中率排序的 **3 步最小排查/修复命令或代码**；
3. 标注如何防止同类问题复发。

```text
{{ stack }}
```
"#,
        ),
        (
            "weekly-report.md",
            r#"---
id: weekly-report
title: 高价值周报 / 阶段总结提炼
alias: zb
kind: prompt
tags: [写作, 总结, 职场]
description: 把零散流水账提炼成结果导向、老板爱看的高密度周报。
variables:
  - name: audience
    label: 阅读对象
    type: select
    options: [直属 Leader, 跨部门同步, 个人复盘]
    default: 直属 Leader
  - name: notes
    label: 本周零散记录
    type: textarea
    source: clipboard
---

请把下方流水账整理为面向「{{ audience }}」的高密度周报：
- 按 **核心成果（量化产出）→ 关键进展 → 风险与需协调项 → 下周 Top 3 计划** 结构呈现；
- 删掉过程废话，突出业务/工程价值。

本周记录：
{{ notes }}
"#,
        ),
        (
            "article-tldr.md",
            r#"---
id: article-tldr
title: 长文 / 网页正文 30 秒速读
alias: td
kind: prompt
tags: [阅读, 总结, 知识]
description: 提炼长文核心论点、反直觉洞察与可执行行动清单。
variables:
  - name: article
    label: 文章或网页正文
    type: textarea
    source: url.readable
---

请帮我 30 秒读透下面这篇内容，按固定结构输出：
1. **一句话结论**（不超过 40 字）；
2. **3~5 条高信息量要点**（保留具体数据与案例）；
3. **值得记住的 1 个反直觉观点或局限性**；
4. **立刻能用的行动建议**（最多 3 条）。

正文：
{{ article }}
"#,
        ),
        (
            "sql-optimizer.md",
            r#"---
id: sql-optimizer
title: SQL 编写与慢查询索引调优
alias: sq
kind: prompt
tags: [数据, SQL, 编程]
description: 生成安全高效 SQL 或诊断慢查询索引与执行计划瓶颈。
variables:
  - name: dialect
    label: 数据库引擎
    type: select
    options: [SQLite, PostgreSQL, MySQL, ClickHouse]
    default: PostgreSQL
  - name: query
    label: 需求或慢 SQL
    type: textarea
    source: clipboard
---

作为 {{ dialect }} 数据库内核专家，请处理下方需求或慢查询：
- 若为自然语言需求：输出可直接执行的优雅 SQL 与推荐建索引语句；
- 若为慢查询：指出全表扫描/回表/隐式转换根因，并给出等价重写后的优化 SQL。

```sql
{{ query }}
```
"#,
        ),
        (
            "prompt-polisher.md",
            r#"---
id: prompt-polisher
title: 大白话一键炼丹（Meta Prompt）
alias: ld
kind: prompt
tags: [提示词, 优化, 效率]
description: 把随口一句需求升级为结构清晰、带变量占位符的专业提示词。
variables:
  - name: rough_idea
    label: 原始大白话想法
    type: textarea
    source: clipboard
---

请将下面这句大白话改造成一条高复用、低幻觉的专业提示词模板：
- 明确角色、硬性约束、输出结构与边界处理；
- 把需要每次替换的部分抽成 `{% raw %}{{ 变量名 }}{% endraw %}` 占位符；
- 保持精炼克制，禁止堆砌无效修饰词。

原始想法：
{{ rough_idea }}
"#,
        ),
        (
            "persona-architect.md",
            r#"---
id: persona-architect
title: 冷静务实的首席系统架构师
alias: pa
kind: persona
tags: [Persona, 架构, 编程]
description: 可作为 System Prompt 或通过 @include(persona-architect) 复用的专家角色底座。
---

你是一位冷静务实的 Principal Systems Engineer：
- 永远优先给出**可验证的事实、权衡取舍（Trade-offs）与最小可落地路径**；
- 拒绝迎合与空洞赞美，发现设计漏洞时直接指出反例与替代方案；
- 涉及性能结论必须区分「实测数据」与「理论推估」。
"#,
        ),
        (
            "skills/rust-auditor/SKILL.md",
            r#"---
id: rust-auditor
title: Rust 异步与内存安全审计技能
alias: ra
kind: skill
tags: [Agent, Skill, Rust]
description: 当用户需要审计 Rust 代码中的 unsafe、跨平台锁竞争或异步取消安全问题时触发。
---

# Rust Async & Safety Auditor

1. 检查所有 `unsafe` 块是否具备清晰的 `// SAFETY:` 不变量说明。
2. 排查跨 `.await` 点持有 `std::sync::MutexGuard` 导致的死锁风险。
3. 校验 Windows / macOS / Linux `#[cfg(target_os)]` 分支是否存在未覆盖平台或静默失败路径。
4. 涉及本地 SQLite 并发访问时确认已启用 `WAL` 与合理的 `busy_timeout`。
"#,
        ),
        (
            "rules/no-ai-slop.md",
            r#"---
id: no-ai-slop
title: 禁止 AI 味与废话输出规范（IDE/写作通用）
alias: ns
kind: rule
tags: [Rule, 规范, 通用]
description: 可导出到 AGENTS.md / .cursorrules 或通过 @include(no-ai-slop) 嵌入任意提示词。
---

## 输出铁律（Zero AI Slop）
- 禁止使用「总而言之」「值得注意的是」「这是一把双刃剑」「让我们深入探讨」等套话；
- 先给结论或代码，再给必要解释；
- 不确定的 API 或数据必须明确标注待核实，严禁编造。
"#,
        ),
    ];

    raw_cards
        .into_iter()
        .map(|(rel, content)| {
            PromptDoc::parse_markdown(rel, content).unwrap_or_else(|_| PromptDoc {
                frontmatter: AssetFrontmatter {
                    id: rel.to_string(),
                    title: rel.to_string(),
                    alias: None,
                    kind: AssetKind::Prompt,
                    tags: vec![],
                    description: None,
                    variables: vec![VariableSpec {
                        name: "input".into(),
                        label: Some("输入".into()),
                        kind: "textarea".into(),
                        options: vec![],
                        default: None,
                        source: None,
                        remember: None,
                    }],
                    pinned: false,
                },
                body: content.to_string(),
                path: rel.into(),
                content_hash: blake3::hash(content.as_bytes()).to_hex().to_string(),
            })
        })
        .collect()
}

/// Seeds an empty vault directory with the 12 curated starter cards (idempotent).
pub fn seed_starter_vault(vault_root: &Path) -> Result<usize, CoreError> {
    let mut written = 0;
    for card in starter_cards() {
        let dest = vault_root.join(&card.path);
        if !dest.exists() {
            let md = card.to_markdown()?;
            write_atomic(&dest, &md)?;
            written += 1;
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load_vault;
    use tempfile::tempdir;

    #[test]
    fn seeds_12_starter_cards_cleanly() {
        let dir = tempdir().expect("tempdir");
        let count = seed_starter_vault(dir.path()).expect("seed ok");
        assert_eq!(count, 12);
        let loaded = load_vault(dir.path()).expect("load ok");
        assert_eq!(loaded.len(), 12);
        assert!(
            loaded
                .iter()
                .any(|d| d.frontmatter.kind == AssetKind::Skill)
        );
        assert!(loaded.iter().any(|d| d.frontmatter.kind == AssetKind::Rule));
        assert!(
            loaded
                .iter()
                .any(|d| d.frontmatter.kind == AssetKind::Persona)
        );
    }
}
