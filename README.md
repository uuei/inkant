<div align="center">

# 墨咒 · Inkant

**全网开源性能极致、本地优先、Windows 一流体验的 Rust 个人提示词、专家角色与 AI Agent 技能管家**

*Local-First Prompt, Persona, IDE Rule & `SKILL.md` Launcher + Built-in MCP Server — crafted in Rust & Tauri v2.*

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-f59e0b.svg)](#license)
[![Rust 2024](https://img.shields.io/badge/Rust-Edition%202024-orange.svg)](./Cargo.toml)
[![Tauri v2](https://img.shields.io/badge/Tauri-v2-24C8DB.svg)](./apps/desktop/src-tauri/tauri.conf.json)
[![MCP rmcp](https://img.shields.io/badge/MCP-Official%20rmcp-10b981.svg)](./crates/inkant-mcp)
[![Installer](https://img.shields.io/badge/Desktop%20xz-5.24%20MB-blueviolet.svg)](./BENCHMARK_REPORT.md)
[![Search P95](https://img.shields.io/badge/2.47M%20Chars%20Search-1.01ms%20P95-brightgreen.svg)](./BENCHMARK_REPORT.md)

[实测性能横评 (`BENCHMARK_REPORT.md`)](./BENCHMARK_REPORT.md) · [Windows 真机 5 分钟验收清单](./docs/WINDOWS_VERIFICATION.md) · [架构蓝图 (`docs/BLUEPRINT.md`)](./docs/BLUEPRINT.md)

</div>

---

## 为什么做 Inkant（墨咒）？

现有开源提示词工具往往顾此失彼：**Electron 系工具**动辄 120 MB+ 安装包与 400 MB 内存；**纯 Web / 浏览器插件**无法在微信、VS Code、终端、飞书之间跨应用秒呼秒贴；**CLI 工具**对普通用户门槛极高；绝大多数工具完全不支持**中文拼音首字母检索**、**Win+V 剪贴板无痕还原**，更没有把 **Prompts / Personas / `SKILL.md` / IDE Rules / 本地 MCP Server** 统一进同一套零锁定纯 Markdown 资产库。

**Inkant 用纯 Rust 内核 + 三层渐进式披露一次性解决全部痛点：**
- **5 秒零黑话上手（表层）**：全局 `Alt + Space` 秒呼出 → 拼音首字母 / 2 字母别名秒搜 → 彩色可视化填空胶囊 → `Enter` 无损上屏（自动还原原剪贴板、不污染 `Win+V`）或 `Ctrl + Enter` 原地直出 AI 答案；内置 **12 张中英高频神卡** 与 **10 秒互动试射靶场**。
- **按需展开的 AI 实验室（中层）**：BYOK（系统凭据管理器安全存 Key，支持 OpenAI / Anthropic / Gemini / DeepSeek / OpenRouter / 本地 Ollama）大白话一键炼丹（红绿 Diff 逐条勾选采纳）+ 2~4 模型并发流式飙车（实时 TTFT / TPS / 费用）+ 神回复一键收为 Few-Shot 范例。
- **2026 AI Agent 资产中枢（深层）**：100% 本地纯 `.md` + YAML Frontmatter，内置官方 Rust **`rmcp` 本地 MCP Server**（默认零端口 `stdio` 管道 + 可选 `127.0.0.1` Streamable HTTP），一键同步 `SKILL.md` 与 `AGENTS.md` / `CLAUDE.md` / `.cursorrules`，并自带 **Ray.so 级高清 PNG/SVG 提示词分享卡片导出器**。

---

## 真实界面一览（午夜黑曜 & 暖宣纸双主题）

<table>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/01-spotlight-dark.png" alt="Spotlight Dark" />
      <p align="center"><b>Spotlight 瞬发提词窗（午夜黑曜）</b><br/>拼音首字母 <code>dmsc</code> 秒搜 · 彩色填空胶囊 · 隐私红字一键脱敏上屏</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/02-spotlight-warm-paper.png" alt="Spotlight Warm Paper" />
      <p align="center"><b>Spotlight 瞬发提词窗（暖宣纸浅色）</b><br/>2 字母极速别名 · <code>Ctrl+Enter</code> 原地流式直出 AI 答案</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/03-studio-ai-arena-dark.png" alt="Studio AI Arena" />
      <p align="center"><b>Studio 主工作台 + 多模型并发飙车</b><br/>CodeMirror 6 变量胶囊高亮 · 3 模型同台 TTFT/TPS/费用对比</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/04-time-machine-diff.png" alt="Time Machine Diff" />
      <p align="center"><b>零门槛历史时光机</b><br/>SQLite WAL 增量快照 · 星标永久保留 · 红绿 Diff 一键回滚</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="./docs/screenshots/05-share-card-obsidian.png" alt="Share Card" />
      <p align="center"><b>Ray.so 级提示词分享卡片</b><br/>3 套主题 · 矢量 SVG / 一键复制高清 PNG / 2x PNG 导出</p>
    </td>
    <td width="50%">
      <img src="./docs/screenshots/06-agent-mcp-hub.png" alt="Agent MCP Hub" />
      <p align="center"><b>AI 助手 MCP 一键接入 & 社区生态中心</b><br/>Claude Code / Cursor / Antigravity / Cherry Studio 配置 + Pack 导入</p>
    </td>
  </tr>
</table>

<p align="center">
  <img src="./docs/screenshots/07-onboarding-playground.png" width="49%" alt="10s Playground" />
  <img src="./docs/screenshots/08-studio-compact-warm-paper.png" width="49%" alt="Compact Warm Paper Studio" />
</p>

---

## 硬核实测性能一览（零编造，可一键复现）

全部数据来自 [`./scripts/bench/run_all.sh`](./scripts/bench/run_all.sh) 本机实测（详细对比与 15 维度全网开源项目横评见 **[`BENCHMARK_REPORT.md`](./BENCHMARK_REPORT.md)**）：

| 核心指标 | Inkant 实测结果 | 对比常见 Electron 系开源方案 |
| --- | --- | --- |
| **桌面端压缩等价体积（xz / gzip）** | **`5.24 MB` / `6.39 MB`**（未压缩 `12.43 MB`） | 普遍 90–160 MB（小 **17–30×**） |
| **常驻进程峰值内存 (`inkant mcp` / `cli`)** | **`10.12 MB` / `10.38 MB`** + Studio 关窗即毁 | 普遍 250–500 MB+ |
| **2,000 篇（247 万字中英混合）拼音热搜 P95** | **`1.014 ms`**（P50 **`0.515 ms`**） | 多数不支持拼音首字母或 >30 ms |
| **2,000 篇（247 万字）FTS5 全文检索 P95** | **`4.359 ms`**（冷建全库仅 `1.11s`） | — |
| **MCP `search_prompts` P50 / `prompts/get`** | **`0.334 ms` / `0.268 ms`**（千篇库 `0.37 ms`） | 跨进程亚毫秒级响应 |
| **MiniJinja 模板热渲染吞吐量 (`render_fast`)** | **`103,471 ops/s`**（完整含 Token `33,853 ops/s`） | — |
| **SQLite WAL 400 事务并发压测** | **`0 SQLITE_BUSY`**（0.60s 全绿） | 绝不锁库丢快照 |

---

## 核心特性矩阵

- **Windows-First 原生体验**：`WS_EX_TOOLWINDOW` 隐身任务栏、先还焦再隐藏避免 `ForegroundLockTimeout`、`GetAsyncKeyState` 清理冲突修饰键、自动区分现代终端 (`WindowsTerminal.exe` → `Ctrl+Shift+V`) 与经典控制台 (`cmd`/`powershell` → `Ctrl+V`)、`ExcludeClipboardContentFromMonitorProcessing` 防污染 `Win+V` 历史、零全局键盘钩子（绝不触发安全软件报毒）、中文 IME 60ms 组合态防误触护栏。
- **动态上下文模板引擎**：`minijinja`（启用 `unicode` + `fuel` 熔断 + 2 MiB 输出上限）、AST 变量自动提取、`@include(slug)` 嵌套与循环检测、`{{clipboard}}`、沙盒化 `{{file:...}}`（防目录穿越/隐藏文件/SSTI）、防 SSRF 网页正文抽取 `{{url.readable}}`、显式固定项目 `{{git.diff}}` / `{{git.branch}}`、`tiktoken-rs` 精确 Token 雷达。
- **纵深安全与本地隐私盾**：API Key 全程走 OS 系统凭据管理器（`keyring`）；本地正则 + `RegexSet` 极速扫描并**一键脱敏** OpenAI/Anthropic/GitHub/AWS/阿里云/Slack Token、多行整块 PEM 私钥、数据库 URI（含无用户名 Redis）、中国手机号/身份证号/内网 IP；MCP HTTP 严格仅绑 `127.0.0.1` + 256-bit Bearer Token + `Host`/`Origin` 双重防 DNS Rebinding 校验。
- **生态兼容零迁移成本**：一键导入 **Raycast Snippets / Cherry Studio / Obsidian Vault / RFC 4180 CSV** 与 GitHub Prompt Pack；单向导出标准 `SKILL.md` 与 `AGENTS.md` / `CLAUDE.md` / `.cursorrules`。

---

## 快速上手（Windows 主力端 / macOS / Linux）

### 1. Windows 10/11 一键启动（推荐）

前置要求：[Rust MSVC 工具链 (`rustup`)](https://rustup.rs/)、VS C++ Build Tools、Node.js 22+、`pnpm 12`、WebView2 Runtime（Win11 已自带）。

```powershell
# 一键环境体检 + 安装依赖 + 启动 Tauri v2 桌面端热重载
.\scripts\dev-windows.ps1

# 仅跑 Rust 全量单测 + Clippy -D warnings + 前端类型检查与构建
.\scripts\dev-windows.ps1 -TestAll
```

### 2. CLI 与本地 MCP Server

```bash
# 查看示例库卡片（拼音/关键词检索 + FTS5 增量同步）
cargo run --release -p inkant-cli -- list --vault ./vault-samples

# 渲染带变量的提示词卡片
cargo run --release -p inkant-cli -- render code-review --vault ./vault-samples -v language=Rust -v focus=并发安全

# 隐私敏感信息扫描
cargo run --release -p inkant-cli -- scan "token=sk-1234567890abcdef123456"

# 启动零端口本地 MCP Server（供 Claude Code / Cursor / Antigravity / Cherry Studio 直连）
inkant mcp --stdio --vault /path/to/your/vault

# 单向导出 SKILL.md 或 IDE Rules
inkant export-skill rust-debug --vault ./vault-samples --to ~/.claude/skills
inkant export-rules rust-clean-rule --vault ./vault-samples --to ./AGENTS.md

# 运行本机全套性能横评基准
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

## 工程架构（9 模块 Cargo Workspace）

```text
inkant/
├── crates/
│   ├── inkant-core       # Markdown + YAML 单一真相源、原子写盘、Blake3 Watcher、SQLite WAL 快照、导入导出、MCP 配置生成
│   ├── inkant-search     # 全局 PinyinData + O(1) 缓存 + nucleo 模糊 + jieba-rs FTS5 BM25 + UTF-16 安全高亮
│   ├── inkant-template   # minijinja (unicode+fuel+2MiB) AST 提取、@include DAG、安全 file/URL/Git 注入、tiktoken-rs
│   ├── inkant-llm        # 多 Provider 并发流式对比、AI 炼丹 Diff、Few-Shot 沉淀、费用估算
│   ├── inkant-mcp        # 官方 rmcp Server（常驻 McpState + 只读 WAL FTS5 + 异步写通道 + 防 DNS Rebinding）
│   ├── inkant-os         # 跨平台热键/焦点还焦/无损剪贴板事务状态机（Win32 深度适配 + 并发临界锁）
│   └── inkant-security   # OS Keyring 凭据抽象 + RegexSet 隐私扫描与多行 PEM 一键脱敏盾
├── apps/
│   ├── cli               # 单二进制 `inkant` CLI（list / render / scan / mcp / export-skill / export-rules / bench / doctor）
│   └── desktop           # Tauri v2 + React 19 + Vite 6 + Tailwind v4 + CodeMirror 6 双窗隔离桌面端
├── scripts/
│   ├── dev-windows.ps1   # Windows 一键体检与开发启动脚本
│   ├── e2e_visual_audit.py # Playwright 全链路交互与双主题视觉回归脚本
│   └── bench/            # 一键复现性能压测套件与实测 JSON 基线
├── BENCHMARK_REPORT.md   # 实测性能基准与全网 15 维度开源项目深度横评
└── docs/
    ├── BLUEPRINT.md      # 产品设计蓝图与竞品调研
    ├── WINDOWS_VERIFICATION.md # Windows 真机 5 分钟验收清单
    └── screenshots/      # Playwright 实机截取的 8 张双主题高清界面截图
```

---

## License

Dual-licensed under either of:

- [MIT License](./LICENSE-MIT)
- [Apache License, Version 2.0](./LICENSE-APACHE)

at your option.
