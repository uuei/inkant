# Inkant（墨咒）

**Instant local-first Prompt, Persona & Agent Skill launcher, built in Rust.**

> **面向普通用户**：全局 `Alt/Option + Space` `<30ms` 秒呼出 → 拼音首字母秒搜 → 彩色胶囊填空 → 回车无损上屏（或 `Ctrl/Cmd + Enter` 原地直出 AI 答案）。
> **面向开发者与 AI 智能体玩家**：100% 纯 Markdown + YAML 本地数据主权 + Rust 极速内核 + 内置本地 MCP Server（让 Claude Code / Cursor / Antigravity 直接调用你的个人提示词与 `SKILL.md` 库）。

---

## 核心架构

一套完全 UI 无关的纯 Rust 核心引擎（Cargo Workspace），同时驱动 **Tauri v2 桌面端 + CLI (`inkant`) + 本地 MCP Server**：

```text
inkant/
├── crates/
│   ├── inkant-core       # Markdown + YAML 单一真相源、原子落盘、SQLite WAL 影子缓存、快照 Diff
│   ├── inkant-search     # 拼音首字母 + 模糊打分 + FTS5 中文分词 + UTF-16 安全高亮偏移
│   ├── inkant-template   # minijinja AST 变量提取、@include DAG 循环检测、Token 估算
│   ├── inkant-llm        # 多 Provider 并发流式对比、AI 炼丹 Diff 抽象
│   ├── inkant-mcp        # 本地 MCP Server（stdio / 127.0.0.1 Streamable HTTP + Bearer 鉴权）
│   ├── inkant-os         # 跨平台热键 / 无焦悬浮窗 / 剪贴板无损事务状态机（Windows 优先适配）
│   └── inkant-security   # OS Keychain 抽象 + 本地隐私 PII 红字扫描盾
├── apps/
│   ├── cli               # 单二进制 `inkant` CLI（list / render / scan / mcp / doctor）
│   └── desktop           # Tauri v2 + React 19 + Vite + Tailwind v4 双窗隔离桌面端
├── vault-samples/        # 开箱即用的中英双语提示词与 SKILL.md 示例库
├── scripts/
│   └── dev-windows.ps1   # Windows 一键环境自检与开发启动脚本
└── docs/
    └── BLUEPRINT.md      # 完整竞品调研、功能蓝图与四阶段路线图
```

---

## Windows 快速上手（主力开发平台）

### 前置依赖（Windows 10 / 11）
1. **Rust 工具链（MSVC）**：安装 [rustup](https://rustup.rs/)（默认 `x86_64-pc-windows-msvc`）
2. **Visual Studio C++ Build Tools**：安装「使用 C++ 的桌面开发」工作负载
3. **Node.js 22+ & pnpm**：`corepack enable && corepack prepare pnpm@latest --activate`
4. **WebView2 Runtime**：Windows 11 已自带，Windows 10 若缺失可自动安装

### 一键启动

```powershell
# 1. 一键环境体检 + 启动桌面端热重载开发
.\scripts\dev-windows.ps1

# 2. 仅运行 Rust 全工作区测试与静态检查
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# 3. 体验 CLI（直接加载仓库自带示例库）
cargo run -p inkant-cli -- list --vault ./vault-samples
cargo run -p inkant-cli -- doctor
```

---

## 开发路线图

详见 [docs/BLUEPRINT.md](./docs/BLUEPRINT.md)：
- **Phase 0（当前）**：Cargo Workspace 骨架 + Tauri v2 / React 19 双主题界面壳 + Windows CI & 剪贴板事务/隐私盾核心单元测试
- **Phase 1（极速 MVP）**：Spotlight `<30ms` 呼出 + Windows/macOS/Linux 无损粘贴 + 200 万字 `<2ms` 拼音/FTS5 混合检索 + 10 秒试射靶场
- **Phase 2（降维王牌）**：内置 `rmcp` 本地 MCP Server 一键接入向导 + 多模型并发流式飙车 + AI 炼丹 Diff + `SKILL.md`/Rules 管理
- **Phase 3（v1.0 开源发布）**：Ray.so 级分享卡片导出 + GitHub Prompt Pack 订阅市场 + 三端签名打包与全网性能横评

---

## License

Dual-licensed under either of:
- [MIT License](./LICENSE-MIT)
- [Apache License, Version 2.0](./LICENSE-APACHE)

at your option.
