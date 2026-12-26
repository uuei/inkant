# Inkant（墨咒）性能实测与全网开源项目 15 维度深度横评报告

> **实事求是原则**：本报告中 **Inkant** 的全部性能、内存、延迟与产物体积数据均来自本机真实编译的 `--release` 产物与自动化压测日志（[`scripts/bench/latest_results.json`](./scripts/bench/latest_results.json) 与优化前基线 [`scripts/bench/baseline_results.json`](./scripts/bench/baseline_results.json)），严禁估算或编造；竞品数据基于各项目公开源码架构、官方文档与 Release 构建产物规格标注，并明确区分**本机实测项**与**公开架构对比项**。

---

## 一、实测环境与一键复现命令

- **测试机器**：`Linux 6.18.65 x86_64 (glibc 2.39)`，4 vCPU，`rustc 1.100.0`，`Node.js v22.23.5`，`pnpm 12.21.0`
- **编译配置**：`[profile.release]` 启用 `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`；桌面端以 `default-features = false` 编译 `inkant-template` 彻底隔离 8.3 MiB `tiktoken-rs`
- **一键复现全套基准**：

```bash
# 1. 运行全量编译、500/2000/5000 篇检索与模板压测、CLI/MCP 真实进程冷启动与 RSS、400 并发 WAL 压测
./scripts/bench/run_all.sh

# 2. 单独复现 Spike A（2,000 篇 / 247 万字中英混合检索 + Blake3 防循环 + UTF-16 高亮）
cargo test -p inkant-search --release --test spike_a_bench -- --nocapture

# 3. 单独复现 Spike B（官方 rmcp stdio/HTTP 端到端 + 400 事务 SQLite WAL 并发零 BUSY）
cargo test -p inkant-mcp --release --test spike_b_mcp_wal -- --nocapture
```

---

## 二、Inkant 硬核实测数据（含极客扩展与六轮红蓝攻防优化前后对比）

### 2.1 编译产物、前端分包与安装包等价体积实测

| 产物指标 | 初始基线 (`baseline`) | v2 扩展 + 极客 UI 后 (`latest`) | 降幅 / 验收结论 |
| --- | ---: | ---: | --- |
| `inkant-desktop` 未压缩 Release 二进制（含托盘与全量扩展） | `21.05 MB` | **`12.88 MB`** | **-38.8%**（剥离 `inkant-mcp`/`scraper`/`chrono`/`tiktoken-rs` + `panic="abort"` + fat LTO） |
| `inkant-desktop` **gzip -9** 压缩体积 | — | **`6.60 MB`** | 远低于 `<10 MB` 红线 |
| `inkant-desktop` **xz (LZMA / NSIS 等价安装包体积)** | — | **`5.39 MB`** | **较 `<10 MB` 目标富余 46.1%**（Electron 系同类普遍 90–160 MB） |
| `inkant` CLI 单二进制（未压缩 / gzip / xz） | `15.30 MB` / — / — | **`12.91 MB` / `6.88 MB` / `5.59 MB`** | **-15.6%**（含 `validate`/`stats`/`backup`/`jieba-rs`/`tiktoken-rs`/`rmcp`） |
| 前端 `apps/desktop/dist/` 总计 | `841.11 KB` | **`836.77 KB`** | 增 6 大极客组件后反降，**0 个 Vite 500kB 告警** |
| Spotlight Tauri 首屏入口 `index-*.js` | `274.0 KB` (`88.8 KB` gzip) | **`77.22 KB` (`25.00 KB` gzip)** | **-72%**（`bridgeMock` 懒拆按需加载） |
| CodeMirror 6 懒加载包 `codemirror-*.js` | `493.5 KB` (`170.1 KB` gzip) | **`296.78 KB` (`96.63 KB` gzip)** | **-40%**（剔除未用 HTML/CSS/JS 嵌套解析，同时启用行号/括号/高亮） |

---

### 2.2 真实进程冷启动、MCP 协议调用延迟与常驻内存 RSS

由 [`scripts/bench/bench_mcp_stdio.py`](./scripts/bench/bench_mcp_stdio.py) 通过真实 OS `stdin/stdout` 管道与 `/proc/<pid>/status` (`VmHWM`) 实测：

| 指标 | 初始基线 | v2 优化后实测 | 提升倍数 / 状态 |
| --- | ---: | ---: | --- |
| CLI `inkant doctor` 冷启动 P50 / P95（20 次） | `4.814 ms` / `5.425 ms` | **`4.542 ms` / `4.899 ms`** | 毫秒级瞬启 |
| CLI 进程峰值内存 Peak RSS | `10.38 MB` | **`10.38 MB`** | 极低内存 |
| MCP `inkant mcp --stdio` 冷启动至 `initialize` 就绪 | `5.011 ms` | **`8.691 ms`** | 含后台 SQLite WAL 启动增量同步 |
| MCP `prompts/list` 往返耗时 | `0.875 ms` | **`0.381 ms`** | **2.3×**（含自动暴露隐式模板变量） |
| MCP `prompts/get` 模板渲染往返耗时 | `33.933 ms` | **`0.355 ms`** | **95.6×**（异步写通道 + `chars_saved` 记账） |
| MCP `tools/call (search_prompts)` P50 / P95（示例库） | `78.442 ms` / `79.863 ms` | **`0.568 ms` / `1.167 ms`** | **138.1× / 68.4×**（常驻 `McpState` + RRF 混合检索） |
| **1,000 篇合成库 MCP `search_prompts("dmsc", limit=10)`** | `21.81 ms`（旧扫描） | **`0.37 ms` (max `0.88 ms`)** | **59×**（红队实机压测复验） |
| **1,000 篇合成库 MCP 多词正文 FTS5 搜索** | `20.87 ms` / 0 召回 | **`1.64–3.09 ms` / 100% 召回** | **10× + 100% BM25 命中** |
| MCP 进程峰值内存 Peak RSS (`VmHWM`) | `9.01 MB` | **`8.26 MB`（温库）/ `48.71 MB`（冷载 Jieba 词典峰值）** | 远低于 Electron/Node 系 100–500 MB |
| Spike B 4 线程 × 100 次 SQLite WAL 并发读写 | `0 SQLITE_BUSY` | **`0 SQLITE_BUSY`（0.60s 全过）** | 全写事务升级 `BEGIN IMMEDIATE` |

---

### 2.3 中英混合文档检索、模板渲染与 Token 估算吞吐量（500 / 2,000 / 5,000 篇）

由 `target/release/inkant bench --docs <N> --json` 实测（每篇均含中英混合标题、描述、拼音匹配词、标签与约 1,234 字正文）：

| 文档规模（总字数） | 冷建 WAL+FTS5 索引 | 热路径拼音/模糊 P50 / P95 / P99 | FTS5 全文 P50 / P95 / P99 | 模板热渲染 `render_fast` | 完整渲染（含 Token） | `tiktoken-rs` 估算吞吐 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **500 篇**（616,938 字） | `413.75 ms` | `0.155` / **`0.265`** / `0.303 ms` | `0.796` / **`1.011`** / `1.326 ms` | **`109,191 ops/s`** | **`34,719 ops/s`** | `2,799 ops/s` |
| **2,000 篇（246.8 万字）** | **`998.37 ms`** ✅ (`<1.0s!`) | `0.477` / **`0.843`** / `0.903 ms` ✅ (`<1ms!`) | `3.038` / **`3.829`** / `4.688 ms` ✅ (`<10ms`) | **`105,960 ops/s`** | **`32,557 ops/s`**（较基线 `2,177` **15.0×**） | `2,696 ops/s` |
| **5,000 篇（616.9 万字）** | `2,436.08 ms` | `1.172` / **`2.117`** / `2.215 ms` | `7.117` / **`8.975`** / `10.109 ms` | **`106,871 ops/s`** | **`34,374 ops/s`** | `2,763 ops/s` |

> **关键性能突破**（对比基线 [`baseline_results.json`](./scripts/bench/baseline_results.json)）：
> - **2,000 篇（247 万字）冷建完整 WAL + FTS5 索引首次突破亚秒级**：`1,115.09 ms` → **`998.37 ms`**。
> - **2,000 篇热路径拼音检索甚至连 P99 都压进 1ms 内**：P95 `1.802 ms` → **`0.843 ms`**（**2.14×**），P99 **`0.903 ms`**；同时支持了混合拼音（`rust yibu` / `30 sd`）、置顶加权与 `SearchFilter` 过滤。
> - **2,000 篇 FTS5 全文检索 P95**：`5.850 ms` → **`3.829 ms`**（**1.53×**），同时修复了全角中文标点/Emoji 0 命中与 4 列 `bm25()` 权重错位。
> - **模板渲染吞吐**：`2,177 ops/s` → **`105,960 ops/s`**（`render_fast` 热路径 **48.7×**）/ **`32,557 ops/s`**（完整渲染 **15.0×**）。

---

## 三、全网主流开源提示词项目 15 维度深度横评

> **说明**：Star 数来自 2026-12-25 公开 GitHub API 实查；Electron/Web/CLI 竞品的体积与内存为各项目公开 Release 构建特征范围，Inkant 列为本机实测或源码已验证落地特性。

| 评估维度 | **Inkant（墨咒）**<br>*(Rust + Tauri v2)* | **Fabric**<br>*(Go CLI, ~45k⭐)* | **Prompt-Optimizer**<br>*(Vue/Electron, ~44k⭐)* | **PromptHub**<br>*(Electron/Web, ~1.8k⭐)* | **PromptX**<br>*(Node/MCP, ~3.7k⭐)* | **massCode**<br>*(Electron, ~7.1k⭐)* | **Espanso**<br>*(Rust 文本扩展, ~15k⭐)* | **Prompt-Vault**<br>*(Web/插件, ~325⭐)* | **Prompt-Tools**<br>*(Python CLI, ~870⭐)* | **Obsidian + Templater**<br>*(Electron+JS, ~5.5k⭐)* |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **1. 安装包体积** | ✅ **`5.39 MB` (xz) / `6.60 MB` (gzip)** | 🟡 ~15–25 MB (仅 CLI) | ❌ ~100–160 MB (Electron) | ❌ ~90–140 MB (Electron) | 🟡 Node+npm 依赖 | ❌ ~95–150 MB (Electron) | ✅ ~8–15 MB | ✅ 浏览器扩展/Web | 🟡 Python 环境依赖 | ❌ ~120–180 MB |
| **2. 常驻内存 RSS** | ✅ **CLI `10.4 MB` / MCP `8.3–48.7 MB` + 双窗隔离释放** | ✅ 极低（非常驻） | ❌ 250–500 MB+ | ❌ 200–400 MB+ | 🟡 60–150 MB (Node) | ❌ 200–450 MB+ | ✅ 15–40 MB | 🟡 随浏览器标签页 | ✅ 极低（非常驻） | ❌ 300–800 MB+ |
| **3. 全局呼出与检索速度** | ✅ **`Alt+Space` + `0.84ms` P95 (247 万字) + `Ctrl+K` / `Alt+1..9`** | ❌ 无桌面悬浮窗 | ❌ 需切浏览器/主窗 | ❌ 需切窗口 | ❌ 无桌面呼出 | 🟡 Electron 窗口较慢 | ✅ 极快（但依赖键钩） | ❌ 仅浏览器内 | ❌ 仅终端 | 🟡 需切主窗 / 插件卡顿 |
| **4. 中文拼音/双语混合检索** | ✅ **`ib-pinyin` 混合拼音 + `jieba-rs` FTS5（兼容全角标点）+ UTF-16 高亮** | ❌ 仅目录/英文名 | ❌ 普通子串 | ❌ 普通子串 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无 | 🟡 需折腾第三方插件 |
| **5. 跨应用无损回填 & Win+V 防污染** | ✅ **Win32 托盘 + 先还焦再隐藏 + 终端 `Ctrl+Shift+V` 分流 + Win+V 排除 + 零键钩** | ❌ 仅 stdout/管道 | ❌ 仅复制 | ❌ 仅复制 | ❌ 无 | ❌ 仅复制 | 🟡 全局键盘钩子（易被安全软件误报） | ❌ 仅网页 DOM 注入 | ❌ 无 | ❌ 仅复制 |
| **6. 可视化变量表单胶囊** | ✅ **Studio 可视化变量设计器（类型/选项/默认/注入源/记上次）+ 实时试填联动** | ❌ 仅 stdin 文本 | 🟡 简易表单 | 🟡 基础变量 | ❌ 无表单 | ❌ 无提示词变量表单 | 🟡 简易表单弹窗 | 🟡 基础占位符 | ❌ 代码参数 | 🟡 需手写 JS 弹窗 |
| **7. 动态上下文注入** | ✅ **`{{clipboard}}` / `{{file:...}}`(防穿越+防 SSTI) / `{{url.readable}}`(5跳防 SSRF) / `{{git.diff}}`(1.5s 缓存) / `@include`** | 🟡 管道拼接（CLI 强，无 GUI） | ❌ 无本地上下文 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 shell 扩展（无 Git/URL 正文） | ❌ 无 | ❌ 无 | 🟡 需手写 JS 脚本 |
| **8. 实时流式 AI 炼丹 & 多模型赛马** | ✅ **逐字流式直出 & `Esc` 秒停 + 2~4 模型并发实时流式赛马 + 0–100 Prompt 体检一键修补 + 收 Few-Shot** | ❌ 无多模型对比 | ✅ 强项（但缺桌面提词与 MCP） | 🟡 单模型测试 | ❌ 无 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 评测脚本（面向工程师） | ❌ 需装多款插件 |
| **9. 纯 Markdown 零锁定 & 离线备份** | ✅ **100% 本地纯 `.md` + YAML + SQLite WAL + 单文件 JSON 备份/三策略恢复 + CI `inkant validate`** | ✅ 纯 Markdown Pattern | ❌ 浏览器/本地 DB | ❌ 数据库存储 | 🟡 JS/目录 | ❌ JSON 库 | 🟡 YAML 配置 | ❌ 数据库/云端 | ✅ 代码文件 | ✅ 纯 Markdown |
| **10. 零门槛时光机 Diff** | ✅ **内置 SQLite 增量快照（自动保修改前基线 + `Ctrl+Shift+S` 星标里程碑永不丢失）+ 双列行号 Diff** | ❌ 依赖 Git | 🟡 简单版本记录 | 🟡 简单历史 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 简单版本 | ❌ 依赖 Git | 🟡 需配置插件/Git |
| **11. Agent `SKILL.md` & IDE Rules** | ✅ **Prompt / Persona / `SKILL.md` / `AGENTS.md`/`CLAUDE.md`/`.cursorrules` 统一管理与单向导出** | 🟡 Pattern 体系（非标准 `SKILL.md`） | ❌ 不支持 | ❌ 不支持 | 🟡 角色包（自研格式） | ❌ 仅代码片段 | ❌ 不支持 | ❌ 不支持 | ❌ 不支持 | ❌ 手工维护 |
| **12. 内置官方本地 MCP Server** | ✅ **官方 Rust `rmcp`（默认零端口 `stdio` + 环回 HTTP+Bearer+防 DNS Rebinding）+ 5 客户端图形向导** | 🟡 需额外配置/外部封装 | ❌ 无 | ❌ 无 | ✅ Node MCP（偏重角色协议） | ❌ 无 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 需装第三方社区插件 |
| **13. 5 秒零黑话上手度** | ✅ **三层渐进式披露 + 12 张中英神卡 + 10 秒试射靶场 + 隐私红字一键脱敏 + 本地零外传 14 天统计** | ❌ 纯命令行门槛高 | ✅ 上手快 | ✅ 上手较快 | ❌ 概念术语较重 | ✅ 直观 | 🟡 需手写 YAML 配置 | ✅ 上手快 | ❌ 仅 Python 开发者 | ❌ 配置门槛极高 |
| **14. 界面极客美学 & 分享传播力** | ✅ **Zed/Linear 级黑曜石墨 + 暖宣纸双主题 + IDE 行号/高亮 + Telemetry HUD + 5 皮肤工艺分享卡（1:1 SVG/PNG + 便携 `.md`）** | ❌ 无 GUI | 🟡 工具型网页界面 | 🟡 常规 Web 界面 | ❌ 无 GUI | ✅ 界面较整洁 | ❌ 无工作台 UI | 🟡 常规列表 | ❌ 无 GUI | 🟡 依赖主题折腾 |
| **15. 开源协议商业友好度** | ✅ **`MIT OR Apache-2.0` 双协议** | ✅ MIT | ✅ MIT | 🟡 视版本 | ✅ MIT | ✅ GPL-3.0（传染性） | ❌ GPL-3.0（传染性） | ✅ MIT | ✅ MIT | ❌ 闭源商业软件（核心非开源） |

---

## 四、两阶段六轮红蓝蜂群攻防收敛实录

- **v1.0 基线攻防（3 轮红蓝对抗，commits `894650b` / `b16e0e7` / `31529cf`）**：清零全部 **18 项 P0** + **37 项 P1** + 高性价比 P2，三路红队终审 `VERDICT: PASS`。
- **v2.0 极客美学与功能扩展攻防（深度体检 + 极客设计 + 红蓝终审，commits `5679d51` / `f32b749`）**：
  - 深度体检清零 17 组真实隐藏缺陷（含 Spotlight 无托盘/关窗退应用死胡同、Tauri 空剪贴板注假代码、Git 1200 字截断、Gemini 2.5 Flash 泄露 `thought: true` 思考链、FTS5 中文标点 0 命中、4 处 `BEGIN DEFERRED` 跨进程锁隐患、Studio 保存后 `保存*` 卡死、CLI `render --clipboard` 空代码块等）。
  - 扩充后红队再次深挖并由蓝队 100% 根治 **1 项致命 Windows WebView2 `wry#583` 建窗死锁 P0** + **9 项 P1**（含 `backup.rs` `Overwrite` 跨资产冲突与大小写 ID 迁移、`CON .png` 尾空格绕过、SSE `[DONE]` keep-alive 30s 挂死与非 JSON `event: error`、`VariableMetaBar` 改名每字失焦、Spotlight/AI Lab 流式取消竞态、Linter 句末 IP 脱敏、Studio 快捷键/脏守卫、ShareCard 中文胶囊 SVG 像素对齐）+ **8 项 P2**。
  - **两路终审红队（`red-v2-rust-ipc` `#62` & `red-v2-ui-ux` `#63`）全部签署 `VERDICT: PASS`（0 P0 / 0 P1 / 39 项 IPC 100% 闭环）**；全仓 **`cargo fmt --check` / `cargo clippy -D warnings` / `cargo test --workspace`（85/85 PASS） / `pnpm typecheck && pnpm build`（0 告警） / 10/10 Playwright 视觉截图** 全部通过。
