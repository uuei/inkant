<div align="center">

# 墨咒 · Inkant

**极客美学 · 本地优先 · Windows 一流体验的 Rust 个人提示词、专家角色与 AI Agent 技能管家**

*Local-First Prompt, Persona, IDE Rule & `SKILL.md` Launcher + Real-Time Streaming AI Lab + Built-in MCP Server — crafted in Rust & Tauri v2.*

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-f59e0b.svg)](#license)
[![Rust 2024](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](./Cargo.toml)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB.svg)](./apps/desktop/src-tauri/tauri.conf.json)
[![MCP rmcp](https://img.shields.io/badge/MCP-Official%20rmcp-10b981.svg)](./crates/inkant-mcp)
[![Installer](https://img.shields.io/badge/Desktop%20xz-5.39%20MB-10b981.svg)](./BENCHMARK_REPORT.md)
[![Search P95](https://img.shields.io/badge/2.47M%20Chars%20Search-0.84ms%20P95-brightgreen.svg)](./BENCHMARK_REPORT.md)
[![Tests](https://img.shields.io/badge/Rust%20Tests-85%2F85%20PASS-brightgreen.svg)](#工程质量与验证)

[实测性能横评 (`BENCHMARK_REPORT.md`)](./BENCHMARK_REPORT.md) · [Windows 真机 5 分钟验收清单](./docs/WINDOWS_VERIFICATION.md) · [架构蓝图 (`docs/BLUEPRINT.md`)](./docs/BLUEPRINT.md)

</div>

---

## 为什么选择 Inkant（墨咒）？

现有开源提示词工具往往顾此失彼：**Electron 系工具**动辄 120 MB+ 安装包与 400 MB 内存；**纯 Web / 浏览器插件**无法在微信、VS Code、终端、飞书之间跨应用秒呼秒贴；**CLI 工具**对普通用户门槛极高；绝大多数工具不支持**中文拼音首字母与混合拼音检索**、**Win+V 剪贴板无痕还原**，更没有把 **Prompts / Personas / `SKILL.md` / IDE Rules / 本地 MCP Server** 统一进同一套零锁定纯 Markdown 资产库。

**Inkant 用纯 Rust 内核 + Zed/Linear 级极客工艺美学 + 三层渐进式披露一次性解决全部痛点：**
- **5 秒零黑话上手（表层）**：全局 `Alt + Space` 秒呼出 → 拼音首字母 / 2 字母别名 / `@pin` `#tag` `kind:` 极速过滤 → 彩色可视化填空胶囊 → `Enter`（或 `Alt+1..9`）无损上屏，或 `Ctrl + Enter` **实时逐字流式直出 AI 答案（支持 `Esc` 毫秒级中止保留已生成文本）**；自带系统托盘、**12 张中英高频神卡** 与 **10 秒互动试射靶场**。
- **IDE 级极客主工作台 & 实时流式 AI 实验室（中层）**：无边界 CodeMirror 6 编辑器（行号槽、活动行、括号匹配、Markdown 轻量高亮与悬空 `@include`/隐私波浪下划线）、可视化**变量胶囊设计器**、`Ctrl+P` **实时试填预览 / 五模型成本雷达 / 0–100 Prompt 体检一键修补**、`Ctrl+K` **全局命令面板**、`Ctrl+/` **实体键帽快捷键图鉴**、28px 底部 **Telemetry HUD 状态栏**，以及 **2~4 模型并发实时流式赛马**（实时跳动 TTFT / TPS / 费用 + 自动标注最快首字/最高速/最低成本 + 一键收为 Few-Shot）。
- **2026 AI Agent 资产中枢 & 零外传数据主权（深层）**：100% 本地纯 `.md` + YAML Frontmatter，内置官方 Rust **`rmcp` 本地 MCP Server**（默认零端口 `stdio` + 环回 HTTP 防 DNS Rebinding），一键同步 `SKILL.md` 与 `AGENTS.md` / `CLAUDE.md` / `.cursorrules`；内置 **100% 本地零外传统计（14 天活跃微柱图）+ 单文件 JSON 离线备份/三策略恢复**、**5 款极客皮肤工艺分享卡片（1:1 矢量 SVG / 2x PNG / 便携 `.md`）**，以及 CI 级 `inkant validate` / `stats` / `backup` CLI 工具链。

---

## 极客工艺界面一览（午夜石墨黑曜 & 暖宣纸双主题 · 10 张实机截图）

<table>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/01-spotlight-dark.png" alt="Spotlight Dark" />
      <p align="center"><b>Spotlight 瞬发提词窗（午夜石墨黑曜）</b><br/>拼音 <code>dmsc</code> 秒搜 · 单行 Telemetry HUD · 隐私红字一键脱敏上屏</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/02-spotlight-warm-paper.png" alt="Spotlight Warm Paper" />
      <p align="center"><b>Spotlight 瞬发提词窗（暖宣纸浅色）</b><br/>过滤胶囊 · 实体 <code>&lt;kbd&gt;</code> 键帽 · <code>Alt+1..9</code> 直贴 &amp; <code>Ctrl+Enter</code> 流式直出</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/03-studio-ai-arena-dark.png" alt="Studio AI Arena" />
      <p align="center"><b>IDE 级主工作台 + 多模型实时流式赛马</b><br/>CodeMirror 6 行号/胶囊高亮 · 3 模型逐字并发流式飙车 + 停止全部 · 28px 底部 HUD</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/09-studio-inspector-vars.png" alt="Variable Designer & Inspector" />
      <p align="center"><b>可视化变量胶囊设计器 + 实时试填 / 成本 / 体检抽屉</b><br/>零 YAML 手写管理变量选项/默认值/注入源 · 联动 AI 实验室与 0–100 Prompt 体检</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/04-time-machine-diff.png" alt="Time Machine Diff" />
      <p align="center"><b>零门槛历史时光机</b><br/>时间轴指纹 · <code>Ctrl+Shift+S</code> 永久星标里程碑 · 双列行号红绿 Diff 一键回滚</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/05-share-card-obsidian.png" alt="Share Card" />
      <p align="center"><b>5 款极客皮肤工艺分享卡片</b><br/>黑曜墨影 / 暖宣朱墨 / 荧光终端 / 东京石墨 / 蓝图制图 · 1:1 SVG/PNG + 便携 <code>.md</code></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/06-agent-mcp-hub.png" alt="Agent MCP Hub" />
      <p align="center"><b>AI 助手 MCP 一键接入 &amp; 社区生态中心</b><br/>Claude Code / Cursor / Antigravity / Cherry Studio · Skills/Rules 导出 · 迁移导入</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/10-command-palette-insights.png" alt="Vault Insights & Backup" />
      <p align="center"><b>100% 本地零外传统计 &amp; 单文件 JSON 离线备份</b><br/>14 天调用活跃微柱图 · 省下击键与时间统计 · 跳过/改名/覆盖留快照三策略恢复</p>
    </td>
  </tr>
</table>

<p align="center">
  <img src="./docs/screenshots/07-onboarding-playground.png" width="49%" alt="10s Playground" />
  <img src="./docs/screenshots/08-studio-compact-warm-paper.png" width="49%" alt="Compact Warm Paper Studio" />
</p>

---

## 硬核实测性能一览（零编造，可一键复现）

全部数据来自 [`./scripts/bench/run_all.sh`](./scripts/bench/run_all.sh) 本机 `--release` 实测（详细对比与全网 15 维度开源项目横评见 **[`BENCHMARK_REPORT.md`](./BENCHMARK_REPORT.md)**）：

| 核心指标 | Inkant 实测结果 | 对比常见 Electron 系开源方案 |
| --- | --- | --- |
| **桌面端压缩等价体积（xz / gzip）** | **`5.39 MB` / `6.60 MB`**（未压缩 `12.88 MB`） | 普遍 90–160 MB（小 **17–30×**） |
| **前端 Spotlight 首屏入口 JS / CodeMirror** | **`25.00 KB` gzip** / **`96.63 KB` gzip**（0 告警） | 首屏极轻、Studio 关窗即毁 |
| **2,000 篇（247 万字）冷建 WAL+FTS5 索引** | **`998.37 ms`**（突破亚秒级） | — |
| **2,000 篇（247 万字）拼音热搜 P50 / P95 / P99** | **`0.477 ms` / `0.843 ms` / `0.903 ms`** | 连 P99 都低于 1ms |
| **2,000 篇（247 万字）FTS5 全文检索 P95** | **`3.829 ms`**（5,000 篇 / 617 万字 `8.975 ms`） | 兼容全角中文标点与 Emoji |
| **MCP `search_prompts` P50 / `prompts/get`** | **`0.568 ms` / `0.355 ms`**（千篇库 `0.37 ms`） | 跨进程亚毫秒级响应 |
| **MiniJinja 模板热渲染吞吐量 (`render_fast`)** | **`105,960 ops/s`**（完整含 Token `32,557 ops/s`） | 极速无阻塞渲染 |
| **SQLite WAL 400 事务并发压测** | **`0 SQLITE_BUSY`**（`BEGIN IMMEDIATE`，0.60s 全绿） | 多进程并发零锁库 |

---

## 快速上手（Windows 主力端 / macOS / Linux）

### 1. Windows 10/11 一键启动（推荐）

前置要求：[Rust MSVC 工具链 (`rustup`)](https://rustup.rs/)、VS C++ Build Tools、Node.js 22+、`pnpm 12`、WebView2 Runtime（Win11 已自带）。

```powershell
# 一键环境体检 + 安装依赖 + 启动 Tauri v2 桌面端热重载
.\scripts\dev-windows.ps1

# 仅跑 Rust 全量 85 组单测 + Clippy -D warnings + 前端类型检查与构建
.\scripts\dev-windows.ps1 -TestAll
```

### 2. 强力 CLI 与本地 MCP Server

```bash
# 查看/筛选示例库卡片（支持 --pinned / --tag / --kind / --json）
cargo run --release -p inkant-cli -- list --vault ./vault-samples --kind prompt

# 渲染带变量的提示词卡片（支持 --clipboard / --git-repo 自动映射到变量源 + --redact 一键脱敏）
cargo run --release -p inkant-cli -- render code-review --vault ./vault-samples -v language=Rust --clipboard "let token = 'sk-1234567890abcdef123456';" --redact

# CI 级 Vault 全量校验（YAML / UTF-8 / ID / 重复别名 / Jinja 语法 / 悬空或循环 @include / 隐私扫描）
cargo run --release -p inkant-cli -- validate --vault ./vault-samples --strict --check-privacy

# 查看本地零外传使用统计
cargo run --release -p inkant-cli -- stats --vault ./vault-samples

# 单文件 JSON 离线备份与恢复（支持 --conflict skip|rename|overwrite）
cargo run --release -p inkant-cli -- backup export --vault ./vault-samples --out ./vault-backup.json
cargo run --release -p inkant-cli -- backup restore --vault ./vault-restored --from ./vault-backup.json --conflict rename

# 启动零端口本地 MCP Server（供 Claude Code / Cursor / Antigravity / Cherry Studio 直连）
inkant mcp --stdio --vault /path/to/your/vault

# 一键复现全套性能横评基准
./scripts/bench/run_all.sh
```

#### Cursor / Claude Code / Antigravity `mcp.json` 一键接入示例

```json
{
  "mcpServers": {
    "inkant": {
      "command": "inkant",
      "args": ["mcp", "--stdio", "--vault", "C:\\Users\\you\\AppData\\Roaming\\com.inkant.app\\vault"]
    }
  }
}
```

---

## 工程质量与验证

- **Rust 全仓**：`cargo fmt --all -- --check`（0 diff）、`cargo clippy --workspace --all-targets -- -D warnings`（0 warnings）、`cargo test --workspace`（**85/85 PASS**）、`cargo tree -p inkant-desktop`（零 `tiktoken-rs`）。
- **前端与视觉 E2E**：`pnpm typecheck && pnpm build`（0 错、0 500kB chunk 告警）、`python3 scripts/e2e_visual_audit.py`（**10/10 双主题高清截图 PASS**、0 console/page errors、4 视口零横向溢出）。
- **Windows 真机验收**：详见 [docs/WINDOWS_VERIFICATION.md](./docs/WINDOWS_VERIFICATION.md)。

---

## License

Dual-licensed under either of:

- [MIT License](./LICENSE-MIT)
- [Apache License, Version 2.0](./LICENSE-APACHE)

at your option.
