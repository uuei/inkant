---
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
